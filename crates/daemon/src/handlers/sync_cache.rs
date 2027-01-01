use super::request_ctx::{err_resp, json_or_500};
use crate::data_plane::DataPlaneSyncRequest;
use crate::state::SpaceState;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use kernel_core::upgrade::find_upgrade_required_error;
use serde::Deserialize;
use serde_json::json;

fn upgrade_required_or_err_resp(fallback: StatusCode, err: &anyhow::Error) -> Response {
    if let Some(upg) = find_upgrade_required_error(err.as_ref()) {
        return (StatusCode::CONFLICT, Json(upg.info.http_409_body())).into_response();
    }
    err_resp(fallback, err.to_string())
}

pub async fn sync_status(SpaceState(state): SpaceState) -> Response {
    Json(state.sync.snapshot(&state.store)).into_response()
}

#[derive(Deserialize)]
pub struct SyncNowBody {
    #[serde(default = "default_sync_force")]
    pub force: bool,
    #[serde(default)]
    pub expected_key_fingerprint: Option<String>,
    #[serde(default)]
    pub expected_sync_target: Option<String>,
}

fn default_sync_force() -> bool {
    true
}

async fn run_post_sync_data_plane(
    state: &crate::state::AppState,
    cp_receipt_1: Option<&kernel_sync::PublicationReceipt>,
    expected_fp: Option<String>,
    expected_target: Option<String>,
) -> crate::data_plane::OrchestratedDataPlaneOutcome {
    let cfg = state.store.live_config();
    let dp_req = crate::data_plane::explicit_sync_now_data_plane_request(&state.store, &cfg);
    let cp_enabled = crate::data_plane::cp_sync_is_enabled(&cfg);
    let out = crate::data_plane::orchestrate_post_cp_data_plane(
        state.store.clone(),
        Some(&state.data_plane),
        dp_req,
        cp_receipt_1,
        expected_fp.clone(),
        cp_enabled,
        || async move {
            let post_rep = state
                .trigger_sync_with_options(false, expected_fp, expected_target)
                .await?;
            Ok(post_rep.publication_receipt)
        },
    )
    .await;
    if let Some(ref err) = out.data_plane_error {
        tracing::warn!("sync_now data_plane sync failed: {}", err);
    }
    if let Some(ref err) = out.post_dp_sync_error {
        tracing::warn!(
            "sync_now post-data-plane control plane publish failed: {}",
            err
        );
    }
    out
}

pub async fn sync_now(
    SpaceState(state): SpaceState,
    body: Option<Json<SyncNowBody>>,
) -> Response {
    let (force, expected_fp, expected_target) = match body {
        Some(Json(b)) => (b.force, b.expected_key_fingerprint, b.expected_sync_target),
        None => (true, None, None),
    };
    if let Some(ref fp) = expected_fp {
        if fp.trim().is_empty() {
            return err_resp(
                StatusCode::BAD_REQUEST,
                "expected_key_fingerprint must not be empty",
            );
        }
    }
    if let Some(ref target) = expected_target {
        if target.trim().is_empty() {
            return err_resp(
                StatusCode::BAD_REQUEST,
                "expected_sync_target must not be empty",
            );
        }
    }
    if force {
        let _ = state.citations.flush(&state.store);
    }
    match state
        .trigger_sync_with_options(force, expected_fp.clone(), expected_target.clone())
        .await
    {
        Ok(report) => {
            let dp_out = run_post_sync_data_plane(
                &state,
                report.publication_receipt.as_ref(),
                expected_fp,
                expected_target,
            )
            .await;
            if let Some(info) = dp_out.upgrade_required {
                return (StatusCode::CONFLICT, Json(info.http_409_body())).into_response();
            }
            let dp_incomplete = dp_out
                .data_plane_report
                .as_ref()
                .is_some_and(|r| r.incomplete);
            let combined_error = dp_out.combined_error();
            let partial = combined_error.is_some() || dp_incomplete;
            Json(json!({
                "ok": !partial,
                "partial_success": partial,
                "report": report,
                "data_plane": dp_out.data_plane_report,
                "data_plane_error": combined_error,
                "status": state.sync.snapshot(&state.store),
            }))
            .into_response()
        }
        Err(e) => upgrade_required_or_err_resp(StatusCode::BAD_REQUEST, &e),
    }
}

#[derive(Deserialize, Default)]
pub struct SyncCompactBody {
    #[serde(default)]
    pub local_only: bool,
    #[serde(default)]
    pub prune_now: bool,
    #[serde(default)]
    pub expected_key_fingerprint: Option<String>,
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
    if let Some(ref fp) = req.expected_key_fingerprint {
        if fp.trim().is_empty() {
            return err_resp(
                StatusCode::BAD_REQUEST,
                "expected_key_fingerprint must not be empty",
            );
        }
    }
    match state
        .trigger_compact_with_expected_key(
            req.local_only,
            req.prune_now,
            req.expected_key_fingerprint,
        )
        .await
    {
        Ok(report) => Json(json!({
            "ok": true,
            "report": report,
            "status": state.sync.snapshot(&state.store),
        }))
        .into_response(),
        Err(e) => {
            let status = classify_sync_compact_error_status(&e.to_string());
            upgrade_required_or_err_resp(status, &e)
        }
    }
}

pub async fn cache_status(SpaceState(state): SpaceState) -> Response {
    let max_bytes = state.store.live_config().effective_max_cache_bytes();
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
    let max_bytes = state.store.live_config().effective_max_cache_bytes();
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
    if let Some(ref fp) = req.expected_key_fingerprint {
        if fp.trim().is_empty() {
            return err_resp(
                StatusCode::BAD_REQUEST,
                "expected_key_fingerprint must not be empty",
            );
        }
    }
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
        Err(e) => upgrade_required_or_err_resp(StatusCode::BAD_REQUEST, &e),
    }
}
