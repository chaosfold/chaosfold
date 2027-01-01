use crate::handlers::{control_plane_err_resp, err_resp, DaemonRequestContext};
use crate::state::SpaceState;
use axum::extract::{Path, Query};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::Utc;
use kernel_app::common::ScopePreset;
use kernel_app::knowledge::{upsert_daily_note_with_cap as app_upsert_daily_note, UpsertDailyNoteInput};
use kernel_core::models::checked_sub_days_date;
use kernel_store::daily::{default_local_tz_offset_minutes, make_tz_offset, resolve_date_spec};
use serde::Deserialize;
use serde_json::json;
use std::collections::HashMap;

fn parse_tz_offset(q: &HashMap<String, String>) -> i32 {
    q.get("tz_offset")
        .and_then(|s| s.parse::<i32>().ok())
        .unwrap_or_else(default_local_tz_offset_minutes)
}

/// `GET /api/v1/daily?days=30&from=YYYY-MM-DD&to=YYYY-MM-DD&tz_offset=0&scope=all`
pub async fn list_daily(
    SpaceState(state): SpaceState,
    req_ctx: DaemonRequestContext,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let tz_offset = parse_tz_offset(&q);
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

    let now_utc = Utc::now();
    let tz = make_tz_offset(tz_offset);
    let local_today = now_utc.with_timezone(&tz).date_naive();

    let (from_date, to_date) = if let Some(from_raw) = q.get("from").filter(|s| !s.trim().is_empty()) {
        let to_raw = q.get("to").map(|s| s.as_str()).unwrap_or("");
        let spec = if to_raw.trim().is_empty() {
            format!("{}..today", from_raw.trim())
        } else {
            format!("{}..{}", from_raw.trim(), to_raw.trim())
        };
        match resolve_date_spec(&spec, tz_offset, now_utc) {
            Ok(pair) => pair,
            Err(e) => return err_resp(StatusCode::BAD_REQUEST, e.to_string()),
        }
    } else {
        let days = q
            .get("days")
            .and_then(|s| s.parse::<i64>().ok())
            .unwrap_or(30)
            .clamp(1, 365);
        let Some(from_d) = checked_sub_days_date(local_today, days - 1) else {
            return err_resp(StatusCode::BAD_REQUEST, "days offset out of range");
        };
        (
            from_d.format("%Y-%m-%d").to_string(),
            local_today.format("%Y-%m-%d").to_string(),
        )
    };

    match state
        .store
        .daily_rollup(&from_date, &to_date, tz_offset, &scope_filter, false)
    {
        Ok(days) => Json(json!({
            "from_date": from_date,
            "to_date": to_date,
            "tz_offset_minutes": tz_offset,
            "days": days,
        }))
        .into_response(),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

/// `GET /api/v1/daily/{date}?to=YYYY-MM-DD&tz_offset=120&scope=all`
pub async fn get_daily(
    SpaceState(state): SpaceState,
    req_ctx: DaemonRequestContext,
    Path(date_spec): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let tz_offset = parse_tz_offset(&q);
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

    let full_spec = match q.get("to").map(|s| s.trim()).filter(|s| !s.is_empty()) {
        Some(to_part) if !date_spec.contains("..") => format!("{}..{}", date_spec.trim(), to_part),
        _ => date_spec,
    };

    let (from_date, to_date) = match resolve_date_spec(&full_spec, tz_offset, Utc::now()) {
        Ok(pair) => pair,
        Err(e) => return err_resp(StatusCode::BAD_REQUEST, e.to_string()),
    };

    match state
        .store
        .daily_detail(&from_date, &to_date, tz_offset, &scope_filter, false)
    {
        Ok(detail) => Json(detail).into_response(),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[derive(Deserialize)]
pub struct UpsertDailyNoteBody {
    pub headline: Option<String>,
    pub summary: Option<String>,
    pub user_notes: Option<String>,
    pub highlights: Option<Vec<String>>,
    pub tags: Option<Vec<String>>,
    pub scope_id: Option<String>,
    pub tz_offset: Option<i32>,
    pub expected_revision: Option<String>,
}

/// `PUT /api/v1/daily/{date}`
pub async fn upsert_daily_note(
    SpaceState(state): SpaceState,
    req_ctx: DaemonRequestContext,
    Path(date_spec): Path<String>,
    Json(req): Json<UpsertDailyNoteBody>,
) -> Response {
    let facts = req_ctx.request_facts("daily_note");
    let cap = match req_ctx
        .resolve_scope_cap(&state, ScopePreset::ScopedAction, None)
        .await
    {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    let input = UpsertDailyNoteInput {
        headline: req.headline,
        summary: req.summary,
        user_notes: req.user_notes,
        highlights: req.highlights,
        tags: req.tags,
        scope_id: req.scope_id,
        tz_offset: req.tz_offset,
        expected_revision: req.expected_revision,
    };
    let out = match app_upsert_daily_note(&state.store, &facts, &cap, &date_spec, input) {
        Ok(v) => v,
        Err(err) => return control_plane_err_resp(err),
    };
    req_ctx.mark_persisted(&state);
    let rev = out.note.as_ref().map(|n| n.revision.clone());
    state.emit("daily_note_updated", &out.date, None, rev);
    Json(json!({ "ok": true, "note": out.note })).into_response()
}
