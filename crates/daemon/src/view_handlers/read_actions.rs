use super::hints::suggested_view_target_for_data;
use super::resolve::{execute_saved_view, resolve_view_inputs};
use super::taxonomy::{
    collect_view_category_counts, format_view_summary, is_inactive_status, parse_mount_override,
    read_view_spec_payload, resolve_existing_view, validation_err_resp,
};
use super::{HandlerResult, ViewManageBody};
use crate::data_handlers::{materialize_data_artifact_version, parse_data_uri};
use crate::handlers::err_resp;
use crate::state::AppState;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use kernel_core::branding::DEFAULT_SCOPE_ID;
use kernel_core::models::{AssetRecord, RecipeRecord};
use kernel_core::scope::ScopeFilter;
use kernel_core::view::{
    lint_view_visual_quality, parse_view_uri, validate_view_spec_str, ViewMount, VIEW_TIER_V1,
};
use kernel_data::view_engine::{
    build_scaffold_view_spec, compile_and_run_view, inspect_parquet_for_scaffold,
    ScaffoldDatasetInput,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;

fn validate_scaffold_asset(
    asset: &AssetRecord,
    active_scope: &str,
    scope_filter: &ScopeFilter,
) -> HandlerResult<()> {
    if is_inactive_status(&asset.verification_status) {
        return Err(Box::new(err_resp(
            StatusCode::CONFLICT,
            format!(
                "dataset '{}' is '{}' and cannot be scaffolded",
                asset.uri, asset.verification_status
            ),
        )));
    }
    if asset.kind != "structured_dataset" {
        return Err(Box::new(err_resp(
            StatusCode::BAD_REQUEST,
            format!(
                "dataset '{}' has kind '{}'; `chaosfold view scaffold` requires tabular `structured_dataset` Parquet tables",
                asset.uri, asset.kind
            ),
        )));
    }
    let ws_accessible = kernel_core::models::is_ws_data_uri(&asset.uri);
    if !ws_accessible && !scope_filter.matches(&asset.scope_id) {
        return Err(Box::new(err_resp(
            StatusCode::FORBIDDEN,
            format!(
                "scope '{}' cannot scaffold dataset '{}' owned by scope '{}'",
                active_scope, asset.uri, asset.scope_id
            ),
        )));
    }
    Ok(())
}

async fn inspect_scaffold_dataset(
    state: &AppState,
    raw: &str,
    bound_slug: Option<&str>,
    active_scope: &str,
    scope_filter: &ScopeFilter,
) -> HandlerResult<(String, ScaffoldDatasetInput)> {
    let parsed = parse_data_uri(raw, bound_slug)
        .map_err(|e| Box::new(err_resp(StatusCode::BAD_REQUEST, e.to_string())))?;
    let Some(asset) = state.store.get_asset(&parsed.base_uri).ok().flatten() else {
        return Err(Box::new(err_resp(
            StatusCode::NOT_FOUND,
            format!("dataset not found: {}", parsed.base_uri),
        )));
    };
    validate_scaffold_asset(&asset, active_scope, scope_filter)?;
    let local_path = materialize_data_artifact_version(state, &asset, parsed.version.as_deref())
        .await
        .map_err(|e| {
            Box::new(err_resp(
                StatusCode::BAD_REQUEST,
                format!("failed to materialize '{}': {}", asset.uri, e),
            ))
        })?;
    let bytes = fs::read(&local_path).map_err(|e| {
        Box::new(err_resp(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("failed to read materialized parquet '{}': {}", asset.uri, e),
        ))
    })?;
    let pk_columns: Vec<String> = asset
        .provenance
        .get("pk_columns")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(ToString::to_string))
                .collect()
        })
        .unwrap_or_default();
    let meta = inspect_parquet_for_scaffold(&bytes, &pk_columns).map_err(|e| {
        Box::new(err_resp(
            StatusCode::BAD_REQUEST,
            format!("failed to inspect parquet '{}': {}", asset.uri, e),
        ))
    })?;
    let uri = asset.uri.clone();
    Ok((
        uri,
        ScaffoldDatasetInput {
            uri: asset.uri,
            name: parsed.name,
            title: asset.title,
            pk_columns,
            columns: meta.columns,
            row_count: meta.row_count,
            unique_single_col: meta.unique_single_col,
            pk_is_valid_unique: meta.pk_is_valid_unique,
            category_col: meta.category_col,
        },
    ))
}

pub(super) async fn handle_scaffold(
    state: &AppState,
    req: &ViewManageBody,
    bound_slug: Option<&str>,
    active_scope: &str,
    scope_filter: &ScopeFilter,
) -> Response {
    let mount_override = match parse_mount_override(req.mount.as_deref()) {
        Ok(m) => m,
        Err(resp) => return *resp,
    };
    let mut raw_targets = req.targets.clone();
    if raw_targets.is_empty() {
        if let Some(single) = req.target.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            raw_targets.push(single.to_string());
        }
    }
    if raw_targets.is_empty() {
        return err_resp(
            StatusCode::BAD_REQUEST,
            "`chaosfold view scaffold` requires at least one dataset target (`@ws/<name>` or `data://...`)",
        );
    }
    let mut scaffold_inputs = Vec::with_capacity(raw_targets.len());
    let mut resolved_uris = Vec::with_capacity(raw_targets.len());
    for raw in &raw_targets {
        match inspect_scaffold_dataset(state, raw, bound_slug, active_scope, scope_filter).await {
            Ok((uri, input)) => {
                resolved_uris.push(uri);
                scaffold_inputs.push(input);
            }
            Err(resp) => return *resp,
        }
    }
    let mount = mount_override.unwrap_or_else(|| {
        if kernel_core::models::is_ws_data_uri(&resolved_uris[0]) {
            ViewMount::Ws
        } else {
            ViewMount::Nav
        }
    });
    let spec = match build_scaffold_view_spec(
        &scaffold_inputs,
        mount,
        req.title.as_deref(),
        req.description.as_deref(),
        req.category.as_deref(),
    ) {
        Ok(s) => s,
        Err(e) => return err_resp(StatusCode::BAD_REQUEST, e.to_string()),
    };
    let suggested_target = suggested_view_target_for_data(&resolved_uris[0], mount);
    let existing_categories = collect_view_category_counts(
        &state
            .store
            .list_views(&ScopeFilter::All, false)
            .unwrap_or_default(),
    );
    Json(json!({
        "status": "ok",
        "mount": mount.as_str(),
        "suggested_target": suggested_target,
        "datasets": resolved_uris,
        "existing_categories": existing_categories,
        "design_guidance": "Treat this scaffold as a visual-first draft: refine the business title, analytical SQL aggregations, and charts (including composed/ohlc/sub_pane/marginal_y when helpful), and set `default_collapsed: true` on secondary detail tables before `chaosfold view put`.",
        "spec": spec,
    }))
    .into_response()
}

fn resolve_view_list_prefix(
    raw_target: &str,
    bound_slug: Option<&str>,
) -> HandlerResult<String> {
    if raw_target.is_empty() {
        return Ok(String::new());
    }
    if raw_target == "@ws" || raw_target == "@ws/" {
        return Ok(match bound_slug {
            Some(ws) => format!("view://ws/{}/", ws),
            None => "view://ws/".to_string(),
        });
    }
    if let Some(rest) = raw_target.strip_prefix("@shared/") {
        return Ok(format!("view://shared/{}", rest.trim_matches('/')));
    }
    if raw_target.starts_with("view://") {
        return Ok(raw_target.to_string());
    }
    parse_view_uri(raw_target, bound_slug)
        .map(|p| p.uri)
        .map_err(|e| Box::new(err_resp(StatusCode::BAD_REQUEST, e)))
}

pub(super) fn handle_ls(
    state: &AppState,
    req: &ViewManageBody,
    bound_slug: Option<&str>,
    scope_filter: &ScopeFilter,
) -> Response {
    let mount_filter = match parse_mount_override(req.mount.as_deref()) {
        Ok(m) => m,
        Err(resp) => return *resp,
    };
    let raw_target = req.target.as_deref().map(str::trim).unwrap_or("");
    let prefix = match resolve_view_list_prefix(raw_target, bound_slug) {
        Ok(p) => p,
        Err(resp) => return *resp,
    };
    let effective_filter =
        if prefix.starts_with("view://ws/") || mount_filter == Some(ViewMount::Nav) {
            &ScopeFilter::All
        } else {
            scope_filter
        };
    let matched: Vec<RecipeRecord> = state
        .store
        .list_views(effective_filter, req.include_inactive)
        .unwrap_or_default()
        .into_iter()
        .filter(|v| {
            if !prefix.is_empty()
                && v.uri != prefix.trim_end_matches('/')
                && !v.uri.starts_with(&format!("{}/", prefix.trim_end_matches('/')))
            {
                return false;
            }
            if let Some(mf) = mount_filter {
                let vm = v
                    .provenance
                    .get("mount")
                    .and_then(|x| x.as_str())
                    .unwrap_or(if v.uri.starts_with("view://ws/") {
                        "ws"
                    } else {
                        "nav"
                    });
                if vm != mf.as_str() {
                    return false;
                }
            }
            true
        })
        .collect();
    let categories = collect_view_category_counts(&matched);
    let mut items: Vec<Value> = matched
        .iter()
        .map(|v| format_view_summary(&state.store, v))
        .collect();
    items.sort_by(|a, b| {
        let ta = a.get("updated_at").and_then(Value::as_str).unwrap_or("");
        let tb = b.get("updated_at").and_then(Value::as_str).unwrap_or("");
        tb.cmp(ta)
    });
    Json(json!({
        "status": "ok",
        "total": items.len(),
        "categories": categories,
        "items": items,
    }))
    .into_response()
}

pub(super) fn handle_get(
    state: &AppState,
    req: &ViewManageBody,
    bound_slug: Option<&str>,
) -> Response {
    let view = match resolve_existing_view(&state.store, req.target.as_deref(), bound_slug) {
        Ok(v) => v,
        Err(resp) => return *resp,
    };
    let spec_val: Value = serde_json::from_str(&view.body).unwrap_or(Value::Null);
    let mut out = format_view_summary(&state.store, &view);
    let obj = out.as_object_mut().expect("summary object");
    obj.insert("spec".into(), spec_val);
    obj.insert("provenance".into(), view.provenance);
    Json(out).into_response()
}

fn resolve_draft_existing_and_scope(
    state: &AppState,
    req: &ViewManageBody,
    parsed_uri: Option<&kernel_core::view::ParsedViewUri>,
    active_scope: &str,
) -> (String, Option<RecipeRecord>) {
    let check_scope = req
        .scope
        .as_deref()
        .filter(|s| !s.trim().is_empty() && *s != "all")
        .map(ToString::to_string)
        .unwrap_or_else(|| {
            if parsed_uri.is_some_and(|p| p.namespace == "shared") {
                DEFAULT_SCOPE_ID.to_string()
            } else {
                active_scope.to_string()
            }
        });
    let existing = parsed_uri
        .and_then(|p| state.store.get_recipe_by_id_or_uri(&p.uri).ok().flatten())
        .filter(|r| {
            r.tier == VIEW_TIER_V1
                && !matches!(r.verification_status.as_str(), "archived" | "deprecated")
        });
    (check_scope, existing)
}

async fn handle_draft_check(
    state: &AppState,
    req: &ViewManageBody,
    bound_slug: Option<&str>,
    active_scope: &str,
) -> Response {
    let raw_spec = match read_view_spec_payload(req) {
        Ok(s) => s,
        Err(resp) => return *resp,
    };
    let parsed_uri = match req
        .target
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(|t| parse_view_uri(t, bound_slug))
        .transpose()
    {
        Ok(p) => p,
        Err(e) => return err_resp(StatusCode::BAD_REQUEST, e),
    };
    let def_mount = parsed_uri
        .as_ref()
        .map(|p| p.default_mount)
        .unwrap_or(ViewMount::Nav);
    let (spec, mut warnings) = match validate_view_spec_str(&raw_spec, def_mount) {
        Ok(pair) => pair,
        Err(rep) => return validation_err_resp(rep),
    };
    warnings.extend(lint_view_visual_quality(&spec));
    let (check_scope, existing) =
        resolve_draft_existing_and_scope(state, req, parsed_uri.as_ref(), active_scope);
    let old_spec = existing
        .as_ref()
        .and_then(|e| validate_view_spec_str(&e.body, def_mount).ok().map(|(s, _)| s));
    let empty_overrides = BTreeMap::new();
    let sources =
        match resolve_view_inputs(state, &spec, &check_scope, bound_slug, &empty_overrides).await {
            Ok(s) => s,
            Err(rep) => return validation_err_resp(rep),
        };
    let uri_str = parsed_uri
        .as_ref()
        .map(|p| p.uri.as_str())
        .unwrap_or("view://draft/check");
    let snap = match compile_and_run_view(
        uri_str,
        "Draft View",
        "",
        existing.as_ref().map(|e| e.version + 1).unwrap_or(1),
        "draft",
        &spec,
        &sources,
        old_spec.as_ref(),
    )
    .await
    {
        Ok(s) => s,
        Err(rep) => return validation_err_resp(rep),
    };
    Json(json!({
        "ok": snap.passed,
        "mode": "draft_check",
        "warnings": warnings,
        "snapshot": snap,
    }))
    .into_response()
}

pub(super) async fn handle_check(
    state: &AppState,
    req: &ViewManageBody,
    bound_slug: Option<&str>,
    active_scope: &str,
) -> Response {
    let has_draft_payload = req.path.as_deref().is_some_and(|s| !s.trim().is_empty())
        || req.content.as_deref().is_some_and(|s| !s.trim().is_empty());
    if has_draft_payload {
        return handle_draft_check(state, req, bound_slug, active_scope).await;
    }

    let view = match resolve_existing_view(&state.store, req.target.as_deref(), bound_slug) {
        Ok(v) => v,
        Err(resp) => return *resp,
    };
    match execute_saved_view(state, &view).await {
        Ok((snap, spec)) => {
            let warnings = lint_view_visual_quality(&spec);
            let ws_id = view
                .provenance
                .get("workstream_id")
                .and_then(|v| v.as_str())
                .map(ToString::to_string);
            state.emit("view_checked", &view.id, ws_id, None);
            Json(json!({
                "ok": snap.passed,
                "mode": "saved_check",
                "warnings": warnings,
                "snapshot": snap,
            }))
            .into_response()
        }
        Err(resp) => *resp,
    }
}
