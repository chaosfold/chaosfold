use super::request_ctx::{err_resp, json_or_500};
use crate::data_plane::DataPlaneSyncRequest;
use crate::state::SpaceState;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::json;

pub async fn sync_status(SpaceState(state): SpaceState) -> Response {
    Json(state.sync.snapshot(&state.store)).into_response()
}

#[derive(Deserialize)]
pub struct SyncNowBody {
    #[serde(default = "default_sync_force")]
    pub force: bool,
}

fn default_sync_force() -> bool {
    true
}

pub async fn sync_now(
    SpaceState(state): SpaceState,
    body: Option<Json<SyncNowBody>>,
) -> Response {
    let force = body.map(|b| b.force).unwrap_or(true);
    if force {
        let _ = state.citations.flush(&state.store);
    }
    match state.trigger_sync(force).await {
        Ok(report) => {
            let cfg = state.store.live_config();
            let (dp_report, dp_error, post_dp_sync_error) = match crate::data_plane::auto_data_plane_sync_request_for_store(
                &state.store,
                &cfg,
            ) {
                Some(dp_req) => match state.data_plane.sync(state.store.clone(), dp_req).await {
                    Ok(rep) => {
                        let dp_wrote_ops = state.store.wal_op_count() > 0
                            || rep.transcripts_pushed > 0
                            || rep.tables_pushed > 0
                            || rep.todo_images_pushed > 0
                            || rep.bytes_uploaded > 0;
                        let post_err = if dp_wrote_ops {
                            state.trigger_sync(false).await.err().map(|err| {
                                tracing::warn!(
                                    "sync_now post-data-plane control plane publish failed: {}",
                                    err
                                );
                                err.to_string()
                            })
                        } else {
                            None
                        };
                        (Some(rep), None, post_err)
                    }
                    Err(err) => {
                        tracing::warn!("sync_now data_plane sync failed: {}", err);
                        (None, Some(err.to_string()), None)
                    }
                },
                None => (None, None, None),
            };
            let dp_incomplete = dp_report.as_ref().is_some_and(|r| r.incomplete);
            let combined_error = dp_error.or(post_dp_sync_error);
            let partial = combined_error.is_some() || dp_incomplete;
            Json(json!({
                "ok": !partial,
                "partial_success": partial,
                "report": report,
                "data_plane": dp_report,
                "data_plane_error": combined_error,
                "status": state.sync.snapshot(&state.store),
            }))
            .into_response()
        }
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e.to_string()),
    }
}

#[derive(Deserialize, Default)]
pub struct SyncCompactBody {
    #[serde(default)]
    pub local_only: bool,
    #[serde(default)]
    pub prune_now: bool,
}

fn classify_sync_compact_error_status(msg: &str) -> StatusCode {
    let lower = msg.to_ascii_lowercase();
    if lower.contains("unsupported sync backend")
        || lower.contains("sync is disabled")
        || lower.contains("not configured")
        || lower.contains("mismatch")
        || lower.contains("invalid")
    {
        StatusCode::BAD_REQUEST
    } else {
        StatusCode::INTERNAL_SERVER_ERROR
    }
}

pub async fn sync_compact(SpaceState(state): SpaceState, body: axum::body::Bytes) -> Response {
    let req: SyncCompactBody = if body.iter().all(|b| b.is_ascii_whitespace()) {
        SyncCompactBody::default()
    } else {
        match serde_json::from_slice(&body) {
            Ok(parsed) => parsed,
            Err(e) => {
                return err_resp(
                    StatusCode::BAD_REQUEST,
                    format!("invalid compact request JSON: {}", e),
                );
            }
        }
    };
    match state.trigger_compact(req.local_only, req.prune_now).await {
        Ok(report) => Json(json!({
            "ok": true,
            "report": report,
            "status": state.sync.snapshot(&state.store),
        }))
        .into_response(),
        Err(e) => {
            let msg = e.to_string();
            err_resp(classify_sync_compact_error_status(&msg), msg)
        }
    }
}

pub async fn cache_status(SpaceState(state): SpaceState) -> Response {
    let max_bytes = state.store.live_config().data_plane.max_cache_bytes();
    json_or_500(state.hydrated_cache.status(&state.store, max_bytes))
}

#[derive(Deserialize)]
pub struct CachePinBody {
    pub target: String,
    #[serde(default = "default_sync_force")]
    pub pinned: bool,
}

pub async fn cache_pin(SpaceState(state): SpaceState, Json(body): Json<CachePinBody>) -> Response {
    let target = body.target.trim();
    if target.is_empty() {
        return err_resp(StatusCode::BAD_REQUEST, "target is required");
    }
    json_or_500(
        state
            .hydrated_cache
            .set_pin(&state.store, target, body.pinned)
            .map(|updated| {
                json!({
                    "ok": true,
                    "target": target,
                    "pinned": body.pinned,
                    "updated": updated,
                })
            }),
    )
}

#[derive(Deserialize, Default)]
pub struct CachePruneBody {
    #[serde(default)]
    pub force_unpinned: bool,
}

pub async fn cache_prune(
    SpaceState(state): SpaceState,
    body: Option<Json<CachePruneBody>>,
) -> Response {
    let force_unpinned = body.map(|b| b.force_unpinned).unwrap_or(false);
    let max_bytes = state.store.live_config().data_plane.max_cache_bytes();
    json_or_500(
        state
            .hydrated_cache
            .prune(&state.store, max_bytes, force_unpinned),
    )
}

pub async fn data_plane_status(SpaceState(state): SpaceState) -> Response {
    json_or_500(state.data_plane.status(&state.store))
}

pub async fn data_plane_sync(
    SpaceState(state): SpaceState,
    body: Option<Json<DataPlaneSyncRequest>>,
) -> Response {
    let req = body.map(|b| b.0).unwrap_or_default();
    match state.data_plane.sync(state.store.clone(), req).await {
        Ok(report) => {
            if report.transcripts_pushed > 0
                || report.transcripts_hydrated > 0
                || report.tables_pushed > 0
                || report.tables_pulled > 0
                || report.todo_images_pushed > 0
                || report.todo_images_hydrated > 0
            {
                state.emit(
                    "data_plane_synced",
                    &state.store.replica().replica_id,
                    None,
                    None,
                );
            }
            let status = state.data_plane.status(&state.store).ok();
            let ok = !report.incomplete;
            Json(json!({
                "ok": ok,
                "report": report,
                "status": status,
            }))
            .into_response()
        }
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e.to_string()),
    }
}
