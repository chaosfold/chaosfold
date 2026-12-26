use super::{HandlerResult, ViewManageBody};
use crate::handlers::{control_plane_err_resp, err_resp};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use kernel_core::models::{RecipeRecord, Workstream};
use kernel_core::scope::ScopeFilter;
use kernel_core::view::{ViewMount, ViewValidationReport};
use kernel_store::Store;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;

pub use kernel_app::recipe::effective_view_category;

pub(super) fn is_inactive_status(st: &str) -> bool {
    matches!(st, "disabled" | "deprecated" | "archived")
}

pub(super) fn parse_mount_override(raw: Option<&str>) -> HandlerResult<Option<ViewMount>> {
    let Some(m) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    match m {
        "nav" => Ok(Some(ViewMount::Nav)),
        "ws" => Ok(Some(ViewMount::Ws)),
        _ => Err(Box::new(err_resp(
            StatusCode::BAD_REQUEST,
            format!("invalid mount '{}' (expected 'nav' or 'ws')", m),
        ))),
    }
}

pub(super) fn read_view_spec_payload(req: &ViewManageBody) -> HandlerResult<String> {
    if let Some(p) = req.path.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        return fs::read_to_string(p).map_err(|e| {
            Box::new(err_resp(
                StatusCode::BAD_REQUEST,
                format!("failed to read ViewSpec file '{}': {}", p, e),
            ))
        });
    }
    if let Some(txt) = req.content.as_ref().filter(|s| !s.trim().is_empty()) {
        return Ok(txt.clone());
    }
    Err(Box::new(err_resp(
        StatusCode::BAD_REQUEST,
        "ViewSpec JSON is required (`--file <path|->` or piped stdin)",
    )))
}

pub(super) fn validation_err_resp(report: ViewValidationReport) -> Response {
    (StatusCode::UNPROCESSABLE_ENTITY, Json(report)).into_response()
}

pub fn collect_view_category_counts(views: &[RecipeRecord]) -> Vec<Value> {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for v in views {
        let (_, eff) = effective_view_category(v);
        *counts.entry(eff).or_insert(0) += 1;
    }
    counts
        .into_iter()
        .map(|(path, count)| json!({ "path": path, "count": count }))
        .collect()
}

pub fn build_view_taxonomy_snapshot(store: &Store) -> Value {
    let active = store
        .list_views(&ScopeFilter::All, false)
        .unwrap_or_default();
    let existing_categories = collect_view_category_counts(&active);
    let mut uncategorized_count = 0usize;
    let mut items = Vec::new();
    for v in active.iter().take(40) {
        let (explicit, effective) = effective_view_category(v);
        if explicit.is_none() {
            uncategorized_count += 1;
        }
        let summary = format_view_summary(store, v);
        items.push(json!({
            "uri": summary["uri"],
            "shorthand": summary["shorthand"],
            "title": summary["title"],
            "mount": summary["mount"],
            "category": explicit,
            "effective_category": effective,
            "workstream_slug": summary["workstream_slug"],
            "updated_at": summary["updated_at"],
        }));
    }
    json!({
        "total_active_views": active.len(),
        "uncategorized_count": uncategorized_count,
        "existing_categories": existing_categories,
        "views": items,
    })
}

pub(super) fn effective_view_updated_at(store: &Store, r: &RecipeRecord) -> String {
    r.input_assets
        .iter()
        .filter_map(|uri| store.get_asset(uri).ok().flatten())
        .map(|a| a.updated_at)
        .fold(r.updated_at.clone(), |best, ts| best.max(ts))
}

pub(super) fn format_view_summary(store: &Store, r: &RecipeRecord) -> Value {
    let name = r.uri.rsplit('/').next().unwrap_or(&r.uri).to_string();
    let ws_slug = r
        .provenance
        .get("workstream_slug")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let shorthand = if !ws_slug.is_empty() && r.uri.starts_with(&format!("view://ws/{}/", ws_slug))
    {
        format!("@ws/{}", name)
    } else {
        format!("@{}", r.uri.trim_start_matches("view://"))
    };
    let mount = r
        .provenance
        .get("mount")
        .and_then(|v| v.as_str())
        .unwrap_or(if r.uri.starts_with("view://ws/") {
            "ws"
        } else {
            "nav"
        });
    let (category, effective_category) = effective_view_category(r);
    let (health_status, fingerprint) = match r.last_run_status.split_once('#') {
        Some((st, fp)) => (st, fp),
        None => (r.last_run_status.as_str(), ""),
    };
    json!({
        "id": r.id,
        "uri": r.uri,
        "shorthand": shorthand,
        "name": name,
        "title": r.title,
        "description": r.description,
        "category": category,
        "effective_category": effective_category,
        "mount": mount,
        "version": r.version,
        "verification_status": r.verification_status,
        "health_status": health_status,
        "fingerprint": fingerprint,
        "last_run_at": r.last_run_at,
        "last_run_status": r.last_run_status,
        "input_assets": r.input_assets,
        "workstream_id": r.provenance.get("workstream_id"),
        "workstream_slug": r.provenance.get("workstream_slug"),
        "scope_id": r.scope_id,
        "revision": r.revision,
        "updated_at": effective_view_updated_at(store, r),
    })
}

pub(super) fn resolve_shared_view_workstream(
    store: &Store,
    explicit_ws: Option<&str>,
    existing: Option<&RecipeRecord>,
    ctx_ws: Option<&Workstream>,
) -> HandlerResult<Option<Workstream>> {
    kernel_app::recipe::resolve_shared_view_workstream(store, explicit_ws, existing, ctx_ws)
        .map_err(|e| Box::new(control_plane_err_resp(e)))
}

pub fn list_workstream_active_views(store: &Store, ws: &Workstream) -> Vec<Value> {
    let prefix = format!("view://ws/{}/", ws.slug);
    store
        .list_views(&ScopeFilter::All, false)
        .unwrap_or_default()
        .into_iter()
        .filter(|v| {
            v.uri.starts_with(&prefix)
                || v.provenance
                    .get("workstream_id")
                    .and_then(|x| x.as_str())
                    == Some(ws.id.as_str())
        })
        .map(|v| format_view_summary(store, &v))
        .collect()
}

pub fn list_active_nav_views(store: &Store, scope_filter: &ScopeFilter) -> Vec<Value> {
    let mut out = Vec::new();
    for v in store.list_views(scope_filter, false).unwrap_or_default() {
        let summary = format_view_summary(store, &v);
        if summary["mount"] == "nav" {
            out.push(json!({
                "shorthand": summary["shorthand"],
                "title": summary["title"],
                "health_status": summary["health_status"],
            }));
        }
    }
    out
}

pub(super) fn resolve_existing_view(
    store: &Store,
    raw_target: Option<&str>,
    bound_slug: Option<&str>,
) -> HandlerResult<RecipeRecord> {
    kernel_app::recipe::resolve_existing_view(store, raw_target, bound_slug)
        .map_err(|e| Box::new(control_plane_err_resp(e)))
}

pub(super) fn view_workstream_slug(view: &RecipeRecord) -> Option<&str> {
    if let Some(s) = view
        .provenance
        .get("workstream_slug")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        return Some(s);
    }
    let rest = view.uri.strip_prefix("view://ws/")?;
    rest.split('/').next().filter(|s| !s.is_empty())
}
