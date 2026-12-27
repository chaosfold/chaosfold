use super::request_ctx::{
    control_plane_err_resp, err_resp, extract_request_facts, mark_persisted_from_headers,
    resolve_read_scope,
};
use crate::state::SpaceState;
use axum::extract::{Path, Query};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
pub use kernel_app::knowledge::parse_archive_before_cutoff;
use kernel_app::knowledge::{
    archive_learnings_batch as app_archive_learnings_batch, capture_learning,
    update_learning_status as app_update_learning_status, ArchiveLearningsBatchInput,
    ArchiveLearningsBatchOutcome, CaptureLearningInput, UpdateLearningStatusInput,
};
use kernel_core::models::LearningRecord;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;

pub async fn get_learning(
    SpaceState(state): SpaceState,
    Path(id_or_dl_id): Path<String>,
) -> Response {
    match state.store.get_learning(&id_or_dl_id) {
        Ok(Some(lrn)) => Json(json!({ "learning": lrn })).into_response(),
        Ok(None) => err_resp(
            StatusCode::NOT_FOUND,
            format!("learning not found: {}", id_or_dl_id),
        ),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[derive(Deserialize)]
pub struct CaptureLearningBody {
    pub summary: String,
    #[serde(default)]
    pub details: String,
    #[serde(default)]
    pub why_reusable: String,
    #[serde(default = "default_learning_type")]
    pub learning_type: String,
    #[serde(default)]
    pub pattern_key: String,
    #[serde(default)]
    pub suggested_targets: Vec<String>,
    #[serde(default)]
    pub related_files: Vec<String>,
    pub workstream_id: Option<String>,
    pub scope_id: Option<String>,
}

fn default_learning_type() -> String {
    "observation".into()
}

pub async fn create_learning(
    SpaceState(state): SpaceState,
    headers: HeaderMap,
    Json(req): Json<CaptureLearningBody>,
) -> Response {
    let facts = extract_request_facts(&headers, "api");
    let input = CaptureLearningInput {
        summary: req.summary,
        details: req.details,
        why_reusable: req.why_reusable,
        learning_type: req.learning_type,
        pattern_key: req.pattern_key,
        suggested_targets: req.suggested_targets,
        related_files: req.related_files,
        workstream_id: req.workstream_id,
        scope_id: req.scope_id,
    };
    match capture_learning(&state.store, &facts, input) {
        Ok(out) => {
            mark_persisted_from_headers(&state, &headers);
            state.emit("learning_captured", &out.id, out.workstream_id, None);
            Json(json!({
                "id": out.id,
                "status": out.status,
                "next_hint": "Captured in Learning Inbox. If this is a durable cross-task rule or correction, promote it into the Memory Graph via `chaosfold memory upsert <key> --promote-learning <id> --parent <router_key>`."
            }))
            .into_response()
        }
        Err(err) => control_plane_err_resp(err),
    }
}

pub async fn list_learnings(
    SpaceState(state): SpaceState,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let query = q.get("q").map(|s| s.as_str());
    let status = q.get("status").map(|s| s.as_str());
    let learning_type = q
        .get("type")
        .or_else(|| q.get("learning_type"))
        .map(|s| s.as_str());
    let source_slug = q.get("source_slug").map(|s| s.as_str());
    let limit = q.get("limit").and_then(|s| s.parse().ok()).unwrap_or(50);
    let offset = q.get("offset").and_then(|s| s.parse().ok()).unwrap_or(0);
    let (_, scope_filter) =
        resolve_read_scope(&state, &headers, q.get("scope").map(|s| s.as_str()), true);
    match state.store.search_learnings(
        &kernel_store::LearningSearchFilter {
            query,
            status,
            learning_type,
            source_slug,
            limit,
            offset,
        },
        &scope_filter,
    ) {
        Ok((items, total, status_counts)) => Json(json!({
            "learnings": items,
            "total": total,
            "status_counts": status_counts,
        }))
        .into_response(),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[derive(Deserialize)]
pub struct UpdateLearningStatusBody {
    pub status: String,
    #[serde(default)]
    pub promoted_memory_ids: Vec<String>,
    #[serde(default)]
    pub expected_revision: Option<String>,
}

pub async fn update_learning_status(
    SpaceState(state): SpaceState,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(req): Json<UpdateLearningStatusBody>,
) -> Response {
    let facts = extract_request_facts(&headers, "ui");
    let input = UpdateLearningStatusInput {
        status: req.status,
        promoted_memory_ids: req.promoted_memory_ids,
        expected_revision: req.expected_revision,
    };
    match app_update_learning_status(&state.store, &facts, &id, input) {
        Ok(out) => {
            state.emit("learning_updated", &out.id, None, None);
            Json(json!({ "ok": true, "id": out.id, "status": out.status })).into_response()
        }
        Err(err) => control_plane_err_resp(err),
    }
}

#[derive(Deserialize)]
pub struct ArchiveLearningsBatchBody {
    #[serde(default)]
    pub ids: Vec<String>,
    #[serde(alias = "type")]
    pub learning_type: Option<String>,
    pub before: Option<String>,
    pub dl_prefix: Option<String>,
    pub status: Option<String>,
    pub scope: Option<String>,
    #[serde(default)]
    pub dry_run: bool,
}

fn build_archive_dry_run_response(matched: &[LearningRecord], before_ts: Option<&str>) -> Response {
    let sample: Vec<Value> = matched
        .iter()
        .take(10)
        .map(|l| {
            json!({
                "id": l.id,
                "external_dl_id": l.external_dl_id,
                "learning_type": l.learning_type,
                "timestamp": l.timestamp,
                "summary": l.summary.chars().take(120).collect::<String>(),
            })
        })
        .collect();
    Json(json!({
        "ok": true,
        "dry_run": true,
        "matched_count": matched.len(),
        "archived_count": 0,
        "before_cutoff": before_ts,
        "sample": sample,
    }))
    .into_response()
}

pub async fn archive_learnings_batch(
    SpaceState(state): SpaceState,
    headers: HeaderMap,
    Json(req): Json<ArchiveLearningsBatchBody>,
) -> Response {
    let facts = extract_request_facts(&headers, "ui");
    let input = ArchiveLearningsBatchInput {
        ids: req.ids,
        learning_type: req.learning_type,
        before: req.before,
        dl_prefix: req.dl_prefix,
        status: req.status,
        scope: req.scope,
        dry_run: req.dry_run,
    };
    match app_archive_learnings_batch(&state.store, &facts, input) {
        Ok(ArchiveLearningsBatchOutcome::DryRun {
            matched,
            before_cutoff,
        }) => build_archive_dry_run_response(&matched, before_cutoff.as_deref()),
        Ok(ArchiveLearningsBatchOutcome::Archived {
            archived_ids,
            before_cutoff,
        }) => {
            if !archived_ids.is_empty() {
                state.emit("learning_updated", "batch", None, None);
            }
            Json(json!({
                "ok": true,
                "dry_run": false,
                "matched_count": archived_ids.len(),
                "archived_count": archived_ids.len(),
                "before_cutoff": before_cutoff,
                "archived_ids": archived_ids,
            }))
            .into_response()
        }
        Err(err) => control_plane_err_resp(err),
    }
}
