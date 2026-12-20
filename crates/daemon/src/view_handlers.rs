use crate::data_handlers::{
    is_artifact_locally_available, materialize_data_artifact_version, parse_data_uri,
    resolve_context_workstream,
};
use crate::handlers::{
    actor_from_headers, cwd_from_headers, err_resp, guard_fields_mut, guard_json_value,
    guard_opt_mut, mark_persisted_from_headers, resolve_read_scope, session_id_from_headers,
};
use crate::security::VerifiedBrowserUiRequest;
use crate::state::{AppState, SpaceState};
use axum::extract::{Path as AxumPath, Query};
use axum::http::{Extensions, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use kernel_core::branding::{APP_NAME, DEFAULT_SCOPE_ID};
use kernel_core::models::{new_ulid, now_utc_rfc3339, AssetRecord, RecipeRecord, Workstream};
use kernel_core::ops::OpPayload;
use kernel_core::scope::{build_scope_filter, ScopeFilter};
use kernel_core::view::{
    lint_view_visual_quality, normalize_view_category, parse_view_uri, validate_view_spec_str,
    view_v1_schema_doc, AssertionSeverity, ViewDiagnostic, ViewMount, ViewSpec,
    ViewValidationReport, VIEW_TIER_V1,
};
use kernel_data::view_engine::{
    build_scaffold_view_spec, check_dataset_schema_degradation, compile_and_run_view,
    inspect_parquet_for_scaffold, ScaffoldDatasetInput, ViewInputSource, ViewSnapshot,
    ViewSourceData,
};
use kernel_data::AnalyticalFormat;
use kernel_store::Store;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

#[derive(Debug, Deserialize, Default, Clone)]
pub struct ViewClassifyItemReq {
    pub target: String,
    pub category: String,
}

#[derive(Debug, Deserialize, Default, Clone)]
pub struct RenameViewCategoryReq {
    pub from: String,
    pub to: String,
}

#[derive(Debug, Deserialize, Default)]
pub struct ViewManageBody {
    pub action: String, // schema | scaffold | ls | list | get | check | put | classify | disable | enable | deprecate | archive_broken
    pub target: Option<String>,
    #[serde(default)]
    pub targets: Vec<String>,
    pub path: Option<String>,
    pub content: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub category: Option<String>,
    #[serde(default)]
    pub items: Vec<ViewClassifyItemReq>,
    pub rename_category: Option<RenameViewCategoryReq>,
    pub mount: Option<String>,
    pub reason: Option<String>,
    pub replaced_by: Option<String>,
    pub workstream: Option<String>,
    #[serde(alias = "scope_id")]
    pub scope: Option<String>,
    #[serde(default)]
    pub example: bool,
    #[serde(default)]
    pub include_inactive: bool,
}

#[derive(Debug, Deserialize, Default)]
pub struct RunViewQueryParams {
    pub target: Option<String>,
    pub workstream: Option<String>,
    pub scope: Option<String>,
}

fn is_inactive_status(st: &str) -> bool {
    matches!(st, "disabled" | "deprecated" | "archived")
}

fn parse_mount_override(raw: Option<&str>) -> std::result::Result<Option<ViewMount>, Response> {
    let Some(m) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    match m {
        "nav" => Ok(Some(ViewMount::Nav)),
        "ws" => Ok(Some(ViewMount::Ws)),
        _ => Err(err_resp(
            StatusCode::BAD_REQUEST,
            format!("invalid mount '{}' (expected 'nav' or 'ws')", m),
        )),
    }
}

fn read_view_spec_payload(req: &ViewManageBody) -> std::result::Result<String, Response> {
    if let Some(p) = req.path.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        return fs::read_to_string(p).map_err(|e| {
            err_resp(
                StatusCode::BAD_REQUEST,
                format!("failed to read ViewSpec file '{}': {}", p, e),
            )
        });
    }
    if let Some(txt) = req.content.as_ref().filter(|s| !s.trim().is_empty()) {
        return Ok(txt.clone());
    }
    Err(err_resp(
        StatusCode::BAD_REQUEST,
        "ViewSpec JSON is required (`--file <path|->` or piped stdin)",
    ))
}

fn prettify_category_segment(raw: &str) -> String {
    let mut parts = Vec::new();
    for seg in raw.split(['_', '-', '.']) {
        if seg.is_empty() {
            continue;
        }
        let mut chars = seg.chars();
        let first = chars.next().expect("non-empty segment");
        let mut word = first.to_uppercase().to_string();
        word.push_str(chars.as_str());
        parts.push(word);
    }
    if parts.is_empty() {
        raw.to_string()
    } else {
        parts.join(" ")
    }
}

/// Return `(explicit_category, effective_category)` for a saved View.
/// Explicit `provenance.category` always wins; otherwise derives a deterministic fallback
/// from the View URI namespace (`view://shared/<domain>/<name>` or `view://ws/<slug>/<name>`).
pub fn effective_view_category(r: &RecipeRecord) -> (Option<String>, String) {
    if let Some(explicit) = r
        .provenance
        .get("category")
        .and_then(Value::as_str)
        .and_then(|s| normalize_view_category(s).ok())
    {
        return (Some(explicit.clone()), explicit);
    }
    if let Some(rest) = r.uri.strip_prefix("view://shared/") {
        if let Some((domain_part, _)) = rest.rsplit_once('/') {
            let pretty: Vec<String> = domain_part
                .split('/')
                .filter(|s| !s.is_empty())
                .map(prettify_category_segment)
                .collect();
            return (None, pretty.join("/"));
        }
    } else if let Some(rest) = r.uri.strip_prefix("view://ws/") {
        let slug = rest.split('/').next().unwrap_or(rest);
        return (None, format!("Workstreams/{}", slug));
    }
    (None, "Uncategorized".to_string())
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

fn effective_view_updated_at(store: &Store, r: &RecipeRecord) -> String {
    r.input_assets
        .iter()
        .filter_map(|uri| store.get_asset(uri).ok().flatten())
        .map(|a| a.updated_at)
        .fold(r.updated_at.clone(), |best, ts| best.max(ts))
}

fn format_view_summary(store: &Store, r: &RecipeRecord) -> Value {
    let name = r.uri.rsplit('/').next().unwrap_or(&r.uri).to_string();
    let ws_slug = r
        .provenance
        .get("workstream_slug")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let shorthand = if !ws_slug.is_empty() && r.uri.starts_with(&format!("view://ws/{}/", ws_slug)) {
        format!("@ws/{}", name)
    } else {
        format!("@{}", r.uri.trim_start_matches("view://"))
    };
    let mount = r
        .provenance
        .get("mount")
        .and_then(|v| v.as_str())
        .unwrap_or(if r.uri.starts_with("view://ws/") { "ws" } else { "nav" });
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

fn resolve_shared_view_workstream(
    store: &Store,
    explicit_ws: Option<&str>,
    existing: Option<&RecipeRecord>,
    ctx_ws: Option<&Workstream>,
) -> Result<Option<Workstream>, Response> {
    if let Some(raw) = explicit_ws.map(str::trim).filter(|s| !s.is_empty()) {
        if raw.eq_ignore_ascii_case("none") || raw == "-" {
            return Ok(None);
        }
        return match store.get_workstream_by_id_or_slug(raw).ok().flatten() {
            Some(w) => Ok(Some(w)),
            None => Err(err_resp(
                StatusCode::NOT_FOUND,
                format!("workstream not found: {}", raw),
            )),
        };
    }
    if let Some(w) = existing
        .and_then(|e| e.provenance.get("workstream_id"))
        .and_then(Value::as_str)
        .and_then(|id| store.get_workstream_by_id_or_slug(id).ok().flatten())
    {
        return Ok(Some(w));
    }
    Ok(ctx_ws.cloned())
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

fn resolve_existing_view(
    store: &Store,
    raw_target: Option<&str>,
    bound_slug: Option<&str>,
) -> std::result::Result<RecipeRecord, Response> {
    let Some(raw) = raw_target.map(str::trim).filter(|s| !s.is_empty()) else {
        return Err(err_resp(
            StatusCode::BAD_REQUEST,
            "view target (`@ws/<name>`, `view://...`, or `rcp_...`) is required",
        ));
    };
    if let Some(rec) = store
        .get_recipe_by_id_or_uri(raw)
        .ok()
        .flatten()
        .filter(|r| r.tier == VIEW_TIER_V1)
    {
        return Ok(rec);
    }
    let parsed = match parse_view_uri(raw, bound_slug) {
        Ok(p) => p,
        Err(e) => return Err(err_resp(StatusCode::BAD_REQUEST, e)),
    };
    store
        .get_recipe_by_id_or_uri(&parsed.uri)
        .ok()
        .flatten()
        .filter(|r| r.tier == VIEW_TIER_V1)
        .ok_or_else(|| err_resp(StatusCode::NOT_FOUND, format!("view not found: {}", parsed.uri)))
}

fn asset_blake3_for_version(asset: &AssetRecord, version: &str) -> String {
    let empty = Vec::new();
    let arr = asset
        .provenance
        .get("versions")
        .and_then(Value::as_array)
        .unwrap_or(&empty);
    for item in arr {
        if item.get("version").and_then(Value::as_str) == Some(version) {
            let h = item.get("blake3").and_then(Value::as_str).unwrap_or("");
            if !h.is_empty() {
                return h.to_string();
            }
        }
    }
    asset.etag.clone()
}

async fn resolve_view_inputs(
    state: &AppState,
    spec: &ViewSpec,
    view_scope: &str,
    bound_slug: Option<&str>,
    in_memory_overrides: &BTreeMap<&str, &InMemoryDatasetCandidate<'_>>,
) -> std::result::Result<Vec<ViewInputSource>, ViewValidationReport> {
    let allowed_scope = build_scope_filter(view_scope, state.store.config().scope_mode, None);
    let mut sources = Vec::with_capacity(spec.inputs.len());
    let mut issues = Vec::new();

    for (alias, raw_uri) in &spec.inputs {
        let p_data = match parse_data_uri(raw_uri, bound_slug) {
            Ok(p) => p,
            Err(e) => {
                issues.push(ViewDiagnostic {
                    severity: "error".into(),
                    code: "INVALID_INPUT_URI".into(),
                    path: format!("$.inputs.{}", alias),
                    message: e.to_string(),
                    allowed: Vec::new(),
                    available_columns: Vec::new(),
                    did_you_mean: None,
                    fix_hint: Some("Use `data://shared/<domain>/<table>` or `data://ws/<slug>/<table>`.".into()),
                    example: None,
                });
                continue;
            }
        };

        if let (true, Some(cand)) = (
            p_data.version.is_none(),
            in_memory_overrides.get(p_data.base_uri.as_str()),
        ) {
            sources.push(ViewInputSource {
                alias: alias.clone(),
                asset_uri: p_data.base_uri,
                version: cand.next_version.to_string(),
                blake3_hash: cand.blake3.to_string(),
                data: ViewSourceData::ParquetBytes(cand.plain_bytes.to_vec()),
            });
            continue;
        }

        let Some(asset) = state.store.get_asset(&p_data.base_uri).ok().flatten() else {
            issues.push(ViewDiagnostic {
                severity: "error".into(),
                code: "MISSING_INPUT_DATASET".into(),
                path: format!("$.inputs.{}", alias),
                message: format!("Input dataset '{}' does not exist.", p_data.base_uri),
                allowed: Vec::new(),
                available_columns: Vec::new(),
                did_you_mean: None,
                fix_hint: Some(format!("Create '{}' via `chaosfold data put` first.", p_data.base_uri)),
                example: None,
            });
            continue;
        };

        if is_inactive_status(&asset.verification_status) {
            issues.push(ViewDiagnostic {
                severity: "error".into(),
                code: "INACTIVE_INPUT_DATASET".into(),
                path: format!("$.inputs.{}", alias),
                message: format!(
                    "Input dataset '{}' is '{}' and cannot be queried.",
                    asset.uri, asset.verification_status
                ),
                allowed: Vec::new(),
                available_columns: Vec::new(),
                did_you_mean: None,
                fix_hint: Some("Re-enable the dataset or bind an active dataset.".into()),
                example: None,
            });
            continue;
        }

        let ws_accessible = kernel_core::models::is_ws_data_uri(&asset.uri);
        if !ws_accessible && !allowed_scope.matches(&asset.scope_id) {
            issues.push(ViewDiagnostic {
                severity: "error".into(),
                code: "INPUT_SCOPE_FORBIDDEN".into(),
                path: format!("$.inputs.{}", alias),
                message: format!(
                    "View in scope '{}' cannot bind dataset '{}' owned by scope '{}'.",
                    view_scope, asset.uri, asset.scope_id
                ),
                allowed: Vec::new(),
                available_columns: Vec::new(),
                did_you_mean: None,
                fix_hint: Some("Save shared cross-project datasets in `personal` scope (`@shared/...`).".into()),
                example: None,
            });
            continue;
        }

        if asset.kind != "structured_dataset" {
            issues.push(ViewDiagnostic {
                severity: "error".into(),
                code: "UNSUPPORTED_INPUT_KIND".into(),
                path: format!("$.inputs.{}", alias),
                message: format!(
                    "Dataset '{}' has kind '{}'; `chaosfold view` SQL inputs require tabular `structured_dataset` Parquet tables.",
                    asset.uri, asset.kind
                ),
                allowed: vec!["structured_dataset".into()],
                available_columns: Vec::new(),
                did_you_mean: None,
                fix_hint: None,
                example: None,
            });
            continue;
        }

        let eff_ver = p_data
            .version
            .clone()
            .unwrap_or_else(|| asset.current_version.clone());
        match materialize_data_artifact_version(state, &asset, p_data.version.as_deref()).await {
            Ok(local_path) => {
                sources.push(ViewInputSource {
                    alias: alias.clone(),
                    asset_uri: asset.uri.clone(),
                    version: eff_ver.clone(),
                    blake3_hash: asset_blake3_for_version(&asset, &eff_ver),
                    data: ViewSourceData::File {
                        path: local_path,
                        format: AnalyticalFormat::Parquet,
                    },
                });
            }
            Err(e) => {
                issues.push(ViewDiagnostic {
                    severity: "error".into(),
                    code: "INPUT_HYDRATION_FAILED".into(),
                    path: format!("$.inputs.{}", alias),
                    message: format!("Failed to materialize '{}': {}", asset.uri, e),
                    allowed: Vec::new(),
                    available_columns: Vec::new(),
                    did_you_mean: None,
                    fix_hint: None,
                    example: None,
                });
            }
        }
    }

    if !issues.is_empty() {
        return Err(ViewValidationReport::from_issues(issues));
    }
    Ok(sources)
}

fn validation_err_resp(report: ViewValidationReport) -> Response {
    (StatusCode::UNPROCESSABLE_ENTITY, Json(report)).into_response()
}

pub struct InMemoryDatasetCandidate<'a> {
    pub base_uri: &'a str,
    pub existing_asset: Option<&'a AssetRecord>,
    pub plain_bytes: &'a [u8],
    pub next_version: &'a str,
    pub blake3: &'a str,
    pub schema_json: &'a Value,
}

#[derive(Default)]
pub struct PreCommitViewGateOutcome {
    pub linked_views: Vec<Value>,
    pub per_dataset_linked_views: BTreeMap<String, Vec<Value>>,
    pub local_status_updates: Vec<(String, String, String)>,
}

fn view_workstream_slug(view: &RecipeRecord) -> Option<&str> {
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

async fn eval_saved_view_spec(
    state: &AppState,
    view: &RecipeRecord,
    spec: &ViewSpec,
) -> std::result::Result<ViewSnapshot, ViewValidationReport> {
    let ws_slug = view_workstream_slug(view);
    let empty_overrides = BTreeMap::new();
    let sources = resolve_view_inputs(state, spec, &view.scope_id, ws_slug, &empty_overrides).await?;
    compile_and_run_view(
        &view.uri,
        &view.title,
        &view.description,
        view.version,
        &view.revision,
        spec,
        &sources,
        None,
    )
    .await
    .map(|mut snap| {
        snap.updated_at = effective_view_updated_at(&state.store, view);
        snap
    })
}

/// Pre-commit Objective Function Gate invoked synchronously inside `chaosfold data put` / `chaosfold data put-batch`
/// BEFORE writing blobs/OpLog:
/// 1. Blocks silent `Numeric -> Utf8` column degradation across dataset versions (`422`).
/// 2. Overlays all candidate datasets in-memory simultaneously and evaluates every active dependent view
///    whose sibling inputs are cached locally, blocking schema breakage and Green -> Red regressions (`422`).
pub async fn pre_commit_data_put_batch_gate(
    state: &AppState,
    candidates: &[InMemoryDatasetCandidate<'_>],
) -> std::result::Result<PreCommitViewGateOutcome, Response> {
    let mut candidate_map: BTreeMap<&str, &InMemoryDatasetCandidate<'_>> = BTreeMap::new();
    for cand in candidates {
        if let Some(prev) = cand.existing_asset {
            if let Some(deg_msg) = check_dataset_schema_degradation(&prev.schema, cand.schema_json) {
                return Err((
                    StatusCode::UNPROCESSABLE_ENTITY,
                    Json(json!({
                        "ok": false,
                        "error": "schema_degradation_blocked",
                        "code": "DATASET_NUMERIC_DEGRADATION",
                        "uri": cand.base_uri,
                        "message": deg_msg,
                        "fix_hint": "Ensure numeric columns do not contain string placeholders ('N/A', 'TBD', currency symbols) before running `chaosfold data put`.",
                    })),
                )
                    .into_response());
            }
        }
        candidate_map.insert(cand.base_uri, cand);
    }

    let mut outcome = PreCommitViewGateOutcome::default();
    let active_views = state
        .store
        .list_views(&ScopeFilter::All, false)
        .unwrap_or_default();

    for view in active_views {
        let default_mount = if view.uri.starts_with("view://ws/") {
            ViewMount::Ws
        } else {
            ViewMount::Nav
        };
        let Ok((spec, _)) = validate_view_spec_str(&view.body, default_mount) else {
            continue;
        };
        let view_ws_slug = view_workstream_slug(&view);
        let mut matched_set: BTreeSet<String> = BTreeSet::new();
        let mut siblings_local = true;
        for u in spec.inputs.values() {
            let Ok(p) = parse_data_uri(u, view_ws_slug) else {
                siblings_local = false;
                continue;
            };
            if p.version.is_none() && candidate_map.contains_key(p.base_uri.as_str()) {
                matched_set.insert(p.base_uri);
            } else {
                let is_loc = match state.store.get_asset(&p.base_uri).ok().flatten() {
                    Some(ast) => {
                        if is_artifact_locally_available(&state.store, &ast, p.version.as_deref()) {
                            true
                        } else if crate::data_plane::resolve_ready_data_plane(&state.store).is_some()
                        {
                            let hyd_res = tokio::time::timeout(
                                std::time::Duration::from_millis(1500),
                                materialize_data_artifact_version(state, &ast, p.version.as_deref()),
                            )
                            .await;
                            matches!(hyd_res, Ok(Ok(_)))
                        } else {
                            false
                        }
                    }
                    None => false,
                };
                if !is_loc {
                    siblings_local = false;
                }
            }
        }
        let matched_uris: Vec<String> = matched_set.into_iter().collect();
        if matched_uris.is_empty() {
            continue;
        }
        if !siblings_local {
            let entry = json!({
                "uri": view.uri,
                "status": "pending_hydration",
            });
            for mu in &matched_uris {
                outcome
                    .per_dataset_linked_views
                    .entry(mu.clone())
                    .or_default()
                    .push(entry.clone());
            }
            outcome.linked_views.push(entry);
            continue;
        }

        // Determine which error assertions were previously passing before this commit
        let mut prev_passing_ids: BTreeSet<String> = BTreeSet::new();
        let mut had_prev_baseline = false;
        let all_matched_existed = matched_uris
            .iter()
            .all(|mu| candidate_map[mu.as_str()].existing_asset.is_some());
        if all_matched_existed {
            if let Ok(old_snap) = eval_saved_view_spec(state, &view, &spec).await {
                had_prev_baseline = true;
                for q in old_snap.queries.values() {
                    for a in &q.assertions {
                        if a.severity == AssertionSeverity::Error && a.passed {
                            prev_passing_ids.insert(a.id.clone());
                        }
                    }
                }
            }
        }

        let new_sources = match resolve_view_inputs(
            state,
            &spec,
            &view.scope_id,
            view_ws_slug,
            &candidate_map,
        )
        .await
        {
            Ok(s) => s,
            Err(rep) => {
                return Err((
                    StatusCode::UNPROCESSABLE_ENTITY,
                    Json(json!({
                        "ok": false,
                        "error": "linked_view_broken",
                        "code": "LINKED_VIEW_BROKEN",
                        "broken_view": view.uri,
                        "diagnostics": rep.diagnostics,
                        "fix_hint": "Active view failed input resolution. Evolve via Expand -> `chaosfold view put` -> Contract.",
                    })),
                )
                    .into_response());
            }
        };

        let matched_label = matched_uris.join(", ");
        let new_snap = match compile_and_run_view(
            &view.uri,
            &view.title,
            &view.description,
            view.version,
            &view.revision,
            &spec,
            &new_sources,
            None,
        )
        .await
        {
            Ok(s) => s,
            Err(rep) => {
                return Err((
                    StatusCode::UNPROCESSABLE_ENTITY,
                    Json(json!({
                        "ok": false,
                        "error": "linked_view_broken",
                        "code": "LINKED_VIEW_BROKEN",
                        "broken_view": view.uri,
                        "diagnostics": rep.diagnostics,
                        "fix_hint": format!(
                            "Saving '{}' would break active view '{}'. Use Expand-and-Contract: keep existing columns first, update the view via `chaosfold view put {}`, then drop old columns.",
                            matched_label, view.uri, view.uri
                        ),
                    })),
                )
                    .into_response());
            }
        };

        let mut regressed = Vec::new();
        for (qname, qsnap) in &new_snap.queries {
            for a in &qsnap.assertions {
                if a.severity != AssertionSeverity::Error || a.passed {
                    continue;
                }
                let is_derived_invariant =
                    a.rule_type == "row_key_unique" || a.rule_type == "base_coverage";
                if is_derived_invariant || !had_prev_baseline || prev_passing_ids.contains(&a.id) {
                    regressed.push(json!({
                        "query": qname,
                        "id": a.id,
                        "rule_type": a.rule_type,
                        "detail": a.detail,
                        "observed": a.observed,
                    }));
                }
            }
        }
        if !regressed.is_empty() {
            let batch_tip = if matched_uris.len() < spec.inputs.len() {
                " If this view checks cross-table invariants across multiple datasets, update them atomically with `chaosfold data put-batch`."
            } else {
                ""
            };
            return Err((
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(json!({
                    "ok": false,
                    "error": "linked_view_broken",
                    "code": "LINKED_VIEW_ASSERTION_REGRESSION",
                    "broken_view": view.uri,
                    "failed_assertions": regressed,
                    "fix_hint": format!(
                        "Incoming rows for '{}' violated active assertions on '{}'. Fix the data defect (e.g. duplicate PKs, missing base rows, or inconsistent values) before saving.{}",
                        matched_label, view.uri, batch_tip
                    ),
                })),
            )
                .into_response());
        }

        let st_label = if new_snap.passed { "passed" } else { "failed" };
        let token = format!("{}#{}", st_label, new_snap.fingerprint);
        outcome
            .local_status_updates
            .push((view.id.clone(), new_snap.generated_at, token));
        let entry = json!({
            "uri": view.uri,
            "status": st_label,
            "error_failures": new_snap.error_failures,
            "warn_failures": new_snap.warn_failures,
            "fingerprint": new_snap.fingerprint,
        });
        for mu in &matched_uris {
            outcome
                .per_dataset_linked_views
                .entry(mu.clone())
                .or_default()
                .push(entry.clone());
        }
        outcome.linked_views.push(entry);
    }

    Ok(outcome)
}

fn view_shorthand_from_uri(uri: &str) -> String {
    if let Some(rest) = uri.strip_prefix("view://ws/") {
        let name = rest.rsplit('/').next().unwrap_or(rest);
        format!("@ws/{}", name)
    } else {
        format!("@{}", uri.trim_start_matches("view://"))
    }
}

pub fn data_shorthand_from_uri(uri: &str) -> String {
    let rest = kernel_core::models::strip_structured_data_scheme(uri).unwrap_or(uri);
    if let Some(ws_rest) = rest.strip_prefix("ws/") {
        let name = ws_rest.rsplit('/').next().unwrap_or(ws_rest);
        format!("@ws/{}", name)
    } else {
        format!("@{}", rest)
    }
}

fn suggested_view_target_for_data(uri: &str, mount: ViewMount) -> String {
    let name = uri.rsplit('/').next().unwrap_or("report");
    if mount == ViewMount::Ws {
        format!("@ws/{}_view", name)
    } else if let Some(rest) = kernel_core::models::strip_structured_data_scheme(uri)
        .and_then(|s| s.strip_prefix("shared/"))
    {
        format!("@shared/{}_view", rest)
    } else {
        format!("@shared/general/{}_view", name)
    }
}

pub fn apply_post_commit_view_status_updates(
    state: &AppState,
    ws_id: Option<String>,
    local_status_updates: Vec<(String, String, String)>,
) {
    for (view_id, gen_at, token) in local_status_updates {
        let _ = state
            .store
            .update_recipe_run_status_local(&view_id, &gen_at, &token);
        state.emit("view_checked", &view_id, ws_id.clone(), None);
    }
}

pub fn build_data_put_view_hint(
    dataset_base_uri: &str,
    kind: &str,
    role: Option<&str>,
    version_count: usize,
    row_count: usize,
    col_count: usize,
    linked_views: &[Value],
) -> Option<String> {
    if kind != "structured_dataset" {
        return None;
    }
    if linked_views.is_empty() {
        if role == Some("intermediate") {
            return None;
        }
        let shorthand = data_shorthand_from_uri(dataset_base_uri);
        let default_mount = if kernel_core::models::is_ws_data_uri(dataset_base_uri) {
            ViewMount::Ws
        } else {
            ViewMount::Nav
        };
        let suggested = suggested_view_target_for_data(dataset_base_uri, default_mount);
        let m = default_mount.as_str();
        Some(format!(
            "linked_views is empty (0 linked views for '{}' v{}, {} rows, {} cols). Keep raw/lookup/audit tables in `chaosfold data` (browsable via Workbench DataTableExplorer; pass `--role intermediate` for scratch tables). If this needs visual charts, trends, comparisons, or a standing cockpit, generate a draft via `chaosfold view scaffold {} --mount {}`, refine its title/SQL/charts, then publish with `chaosfold view put {} --mount {} --file <spec.json>`.",
            dataset_base_uri, version_count, row_count, col_count, shorthand, m, suggested, m
        ))
    } else {
        let mut shorthands = Vec::with_capacity(linked_views.len());
        for lv in linked_views {
            let u = lv["uri"].as_str().unwrap_or_default();
            shorthands.push(view_shorthand_from_uri(u));
        }
        Some(format!(
            "Referenced by view(s) [{}]; pre-commit assertions verified (run `chaosfold view check <view>` anytime to re-verify).",
            shorthands.join(", ")
        ))
    }
}

/// Filter tracked session dataset URIs down to active `structured_dataset` assets explicitly
/// tagged `--role deliverable` or `--role state` that currently have 0 active linked Dynamic Views.
pub fn filter_unlinked_dataset_uris(store: &Store, uris: Vec<String>) -> Vec<String> {
    if uris.is_empty() {
        return Vec::new();
    }
    let active_views = store.list_views(&ScopeFilter::All, false).unwrap_or_default();
    let linked: BTreeSet<String> = active_views
        .into_iter()
        .flat_map(|v| v.input_assets.into_iter())
        .collect();
    let mut out = Vec::new();
    for u in uris {
        if linked.contains(&u) {
            continue;
        }
        let Some(asset) = store.get_asset(&u).ok().flatten() else {
            continue;
        };
        if asset.kind != "structured_dataset" || is_inactive_status(&asset.verification_status) {
            continue;
        }
        let role = asset
            .provenance
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if role != "deliverable" && role != "state" {
            continue;
        }
        out.push(u);
    }
    out
}

pub fn format_unlinked_dataset_view_nudge(session_id: &str, uris: &[String]) -> String {
    let shorthands: Vec<String> = uris.iter().map(|u| data_shorthand_from_uri(u)).collect();
    let first_mount = if kernel_core::models::is_ws_data_uri(&uris[0]) {
        ViewMount::Ws
    } else {
        ViewMount::Nav
    };
    let suggested = suggested_view_target_for_data(&uris[0], first_mount);
    let m = first_mount.as_str();
    format!(
        "[{}] This session saved deliverable/state dataset(s) with 0 linked Dynamic Views: {} (session: `{}`). Keep pure lookup/audit tables in `chaosfold data` (browsable in Workbench DataTableExplorer); if visual charts or a standing cockpit are needed, draft via `chaosfold view scaffold {} --mount {}`, refine its title/SQL/charts (never publish a 0-chart raw table shell), then publish with `chaosfold view put {} --mount {} --file <spec.json>`. If raw `chaosfold data` suffices, tag future writes `--role intermediate` (or omit `--role`) or run `chaosfold session ack --session-id {}`.",
        APP_NAME,
        shorthands.join(", "),
        session_id,
        shorthands.join(" "),
        m,
        suggested,
        m,
        session_id
    )
}

async fn execute_saved_view(
    state: &AppState,
    view: &RecipeRecord,
) -> std::result::Result<(ViewSnapshot, ViewSpec), Response> {
    if is_inactive_status(&view.verification_status) {
        return Err(err_resp(
            StatusCode::CONFLICT,
            format!(
                "view '{}' is '{}' and cannot be executed while inactive",
                view.uri, view.verification_status
            ),
        ));
    }
    let default_mount = if view.uri.starts_with("view://ws/") {
        ViewMount::Ws
    } else {
        ViewMount::Nav
    };
    let (spec, _) = match validate_view_spec_str(&view.body, default_mount) {
        Ok(pair) => pair,
        Err(rep) => return Err(validation_err_resp(rep)),
    };
    let snap = match eval_saved_view_spec(state, view, &spec).await {
        Ok(s) => s,
        Err(rep) => return Err(validation_err_resp(rep)),
    };
    let st_label = if snap.passed { "passed" } else { "failed" };
    let token = format!("{}#{}", st_label, snap.fingerprint);
    let _ = state
        .store
        .update_recipe_run_status_local(&view.id, &snap.generated_at, &token);
    Ok((snap, spec))
}

pub async fn run_view_query(
    SpaceState(state): SpaceState,
    headers: HeaderMap,
    Query(q): Query<RunViewQueryParams>,
) -> Response {
    let (active_scope, scope_filter) =
        resolve_read_scope(&state, &headers, q.scope.as_deref(), false);
    let ctx_ws = resolve_context_workstream(
        &state,
        &headers,
        q.workstream.as_deref(),
        &active_scope,
        &scope_filter,
    );
    let bound_slug = ctx_ws.as_ref().map(|w| w.slug.as_str());
    let view = match resolve_existing_view(&state.store, q.target.as_deref(), bound_slug) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    match execute_saved_view(&state, &view).await {
        Ok((snap, _)) => Json(snap).into_response(),
        Err(resp) => resp,
    }
}

pub async fn run_view_by_id(
    SpaceState(state): SpaceState,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    run_view_query(
        SpaceState(state),
        headers,
        Query(RunViewQueryParams {
            target: Some(id),
            workstream: None,
            scope: None,
        }),
    )
    .await
}

fn check_cross_mount_mirror_conflict(
    incoming_uri: &str,
    incoming_title: &str,
    incoming_ws_id: Option<&str>,
    incoming_inputs: &[String],
    active_peers: &[RecipeRecord],
) -> Option<ViewDiagnostic> {
    let incoming_shared = incoming_uri.starts_with("view://shared/");
    let incoming_set: BTreeSet<&str> = incoming_inputs.iter().map(String::as_str).collect();
    let norm_title = incoming_title.trim();

    for peer in active_peers {
        if peer.uri == incoming_uri {
            continue;
        }
        let peer_shared = peer.uri.starts_with("view://shared/");
        if incoming_shared == peer_shared {
            continue;
        }
        let peer_set: BTreeSet<&str> = peer.input_assets.iter().map(String::as_str).collect();
        if peer_set != incoming_set {
            continue;
        }
        let peer_ws_id = peer
            .provenance
            .get("workstream_id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty());
        let same_ws = incoming_ws_id.is_some() && incoming_ws_id == peer_ws_id;
        let same_title =
            !norm_title.is_empty() && peer.title.trim().eq_ignore_ascii_case(norm_title);
        if !(same_ws || same_title || incoming_set.len() >= 2) {
            continue;
        }
        let fix_hint = if peer_shared {
            format!(
                "Never mirror the same datasets into @ws/* when '{}' already exists. Evolve '{}' directly and link it to your workstream via `chaosfold view classify {} --workstream <slug>` so one single View renders in both Top-Bar Views and the Workstream Views tab.",
                peer.uri, peer.uri, peer.uri
            )
        } else {
            format!(
                "Retire the existing workstream view '{}' first via `chaosfold view deprecate {} --replaced-by {}` before publishing the canonical shared view.",
                peer.uri, peer.uri, incoming_uri
            )
        };
        return Some(ViewDiagnostic {
            severity: "error".into(),
            code: "CROSS_MOUNT_MIRROR_VIEW".into(),
            path: "$.inputs".into(),
            message: format!(
                "Cannot mirror identical input datasets across @shared/* and @ws/*: active view '{}' already covers the exact same {} dataset(s).",
                peer.uri,
                incoming_set.len()
            ),
            allowed: Vec::new(),
            available_columns: Vec::new(),
            did_you_mean: None,
            fix_hint: Some(fix_hint),
            example: None,
        });
    }
    None
}

pub async fn view_manage(
    SpaceState(state): SpaceState,
    headers: HeaderMap,
    extensions: Extensions,
    Json(req): Json<ViewManageBody>,
) -> Response {
    let (mut active_scope, mut scope_filter) =
        resolve_read_scope(&state, &headers, req.scope.as_deref(), false);
    if req
        .scope
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .is_none()
    {
        if let Some(cwd_str) = cwd_from_headers(&headers) {
            active_scope =
                kernel_core::scope::resolve_project_scope(Path::new(&cwd_str), None).scope_id;
            scope_filter = build_scope_filter(&active_scope, state.store.config().scope_mode, None);
        }
    }
    let ctx_ws = resolve_context_workstream(
        &state,
        &headers,
        req.workstream.as_deref(),
        &active_scope,
        &scope_filter,
    );
    let bound_slug = ctx_ws.as_ref().map(|w| w.slug.as_str());

    match req.action.as_str() {
        "schema" => Json(view_v1_schema_doc(req.example)).into_response(),
        "scaffold" => {
            let mount_override = match parse_mount_override(req.mount.as_deref()) {
                Ok(m) => m,
                Err(resp) => return resp,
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
                let parsed = match parse_data_uri(raw, bound_slug) {
                    Ok(p) => p,
                    Err(e) => return err_resp(StatusCode::BAD_REQUEST, e.to_string()),
                };
                let Some(asset) = state.store.get_asset(&parsed.base_uri).ok().flatten() else {
                    return err_resp(
                        StatusCode::NOT_FOUND,
                        format!("dataset not found: {}", parsed.base_uri),
                    );
                };
                if is_inactive_status(&asset.verification_status) {
                    return err_resp(
                        StatusCode::CONFLICT,
                        format!(
                            "dataset '{}' is '{}' and cannot be scaffolded",
                            asset.uri, asset.verification_status
                        ),
                    );
                }
                if asset.kind != "structured_dataset" {
                    return err_resp(
                        StatusCode::BAD_REQUEST,
                        format!(
                            "dataset '{}' has kind '{}'; `chaosfold view scaffold` requires tabular `structured_dataset` Parquet tables",
                            asset.uri, asset.kind
                        ),
                    );
                }
                let ws_accessible = kernel_core::models::is_ws_data_uri(&asset.uri);
                if !ws_accessible && !scope_filter.matches(&asset.scope_id) {
                    return err_resp(
                        StatusCode::FORBIDDEN,
                        format!(
                            "scope '{}' cannot scaffold dataset '{}' owned by scope '{}'",
                            active_scope, asset.uri, asset.scope_id
                        ),
                    );
                }
                let local_path =
                    match materialize_data_artifact_version(&state, &asset, parsed.version.as_deref())
                        .await
                    {
                        Ok(p) => p,
                        Err(e) => {
                            return err_resp(
                                StatusCode::BAD_REQUEST,
                                format!("failed to materialize '{}': {}", asset.uri, e),
                            )
                        }
                    };
                let bytes = fs::read(&local_path).expect("read materialized parquet");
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
                let meta = match inspect_parquet_for_scaffold(&bytes, &pk_columns) {
                    Ok(meta) => meta,
                    Err(e) => {
                        return err_resp(
                            StatusCode::BAD_REQUEST,
                            format!("failed to inspect parquet '{}': {}", asset.uri, e),
                        )
                    }
                };
                resolved_uris.push(asset.uri.clone());
                scaffold_inputs.push(ScaffoldDatasetInput {
                    uri: asset.uri,
                    name: parsed.name,
                    title: asset.title,
                    pk_columns,
                    columns: meta.columns,
                    row_count: meta.row_count,
                    unique_single_col: meta.unique_single_col,
                    pk_is_valid_unique: meta.pk_is_valid_unique,
                    category_col: meta.category_col,
                });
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
        "ls" | "list" => {
            let mount_filter = match parse_mount_override(req.mount.as_deref()) {
                Ok(m) => m,
                Err(resp) => return resp,
            };
            let raw_target = req.target.as_deref().map(str::trim).unwrap_or("");
            let prefix = if raw_target.is_empty() {
                String::new()
            } else if raw_target == "@ws" || raw_target == "@ws/" {
                match bound_slug {
                    Some(ws) => format!("view://ws/{}/", ws),
                    None => "view://ws/".to_string(),
                }
            } else if let Some(rest) = raw_target.strip_prefix("@shared/") {
                format!("view://shared/{}", rest.trim_matches('/'))
            } else if raw_target.starts_with("view://") {
                raw_target.to_string()
            } else {
                match parse_view_uri(raw_target, bound_slug) {
                    Ok(p) => p.uri,
                    Err(e) => return err_resp(StatusCode::BAD_REQUEST, e),
                }
            };
            let effective_filter = if prefix.starts_with("view://ws/")
                || mount_filter == Some(ViewMount::Nav)
            {
                &ScopeFilter::All
            } else {
                &scope_filter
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
                            .unwrap_or(if v.uri.starts_with("view://ws/") { "ws" } else { "nav" });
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
        "get" | "inspect" => {
            let view = match resolve_existing_view(&state.store, req.target.as_deref(), bound_slug) {
                Ok(v) => v,
                Err(resp) => return resp,
            };
            let spec_val: Value = serde_json::from_str(&view.body).unwrap_or(Value::Null);
            let mut out = format_view_summary(&state.store, &view);
            let obj = out.as_object_mut().expect("summary object");
            obj.insert("spec".into(), spec_val);
            obj.insert("provenance".into(), view.provenance);
            Json(out).into_response()
        }
        "check" => {
            let has_draft_payload = req
                .path
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty())
                || req
                    .content
                    .as_deref()
                    .is_some_and(|s| !s.trim().is_empty());
            if has_draft_payload {
                let raw_spec = match read_view_spec_payload(&req) {
                    Ok(s) => s,
                    Err(resp) => return resp,
                };
                let parsed_opt = req
                    .target
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .map(|t| parse_view_uri(t, bound_slug))
                    .transpose();
                let parsed_uri = match parsed_opt {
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
                let check_scope = req
                    .scope
                    .as_deref()
                    .filter(|s| !s.trim().is_empty() && *s != "all")
                    .map(ToString::to_string)
                    .unwrap_or_else(|| {
                        if parsed_uri.as_ref().is_some_and(|p| p.namespace == "shared") {
                            DEFAULT_SCOPE_ID.to_string()
                        } else {
                            active_scope.clone()
                        }
                    });
                let existing = parsed_uri
                    .as_ref()
                    .and_then(|p| state.store.get_recipe_by_id_or_uri(&p.uri).ok().flatten())
                    .filter(|r| {
                        r.tier == VIEW_TIER_V1
                            && !matches!(r.verification_status.as_str(), "archived" | "deprecated")
                    });
                let old_spec = existing
                    .as_ref()
                    .and_then(|e| validate_view_spec_str(&e.body, def_mount).ok().map(|(s, _)| s));
                let empty_overrides = BTreeMap::new();
                let sources = match resolve_view_inputs(&state, &spec, &check_scope, bound_slug, &empty_overrides).await {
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
                return Json(json!({
                    "ok": snap.passed,
                    "mode": "draft_check",
                    "warnings": warnings,
                    "snapshot": snap,
                }))
                .into_response();
            }

            let view = match resolve_existing_view(&state.store, req.target.as_deref(), bound_slug) {
                Ok(v) => v,
                Err(resp) => return resp,
            };
            match execute_saved_view(&state, &view).await {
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
                Err(resp) => resp,
            }
        }
        "put" => {
            let Some(raw_target) = req.target.as_deref().filter(|s| !s.trim().is_empty()) else {
                return err_resp(
                    StatusCode::BAD_REQUEST,
                    "target (`@ws/<name>` or `view://shared/<domain>/<name>`) is required",
                );
            };
            let parsed = match parse_view_uri(raw_target, bound_slug) {
                Ok(p) => p,
                Err(e) => return err_resp(StatusCode::BAD_REQUEST, e),
            };
            let mount_override = match parse_mount_override(req.mount.as_deref()) {
                Ok(m) => m,
                Err(resp) => return resp,
            };
            let raw_spec = match read_view_spec_payload(&req) {
                Ok(s) => s,
                Err(resp) => return resp,
            };
            let (mut spec, mut warnings) =
                match validate_view_spec_str(&raw_spec, parsed.default_mount) {
                    Ok(pair) => pair,
                    Err(rep) => return validation_err_resp(rep),
                };
            if let Some(m) = mount_override {
                spec.mount = m;
            }
            if let Some(ref t) = req.title.as_ref().map(|s| s.trim()).filter(|s| !s.is_empty()) {
                spec.title = Some((*t).to_string());
            }
            if let Some(ref d) = req
                .description
                .as_ref()
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
            {
                spec.description = Some((*d).to_string());
            }
            if let Some(raw_cat) = req
                .category
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                match normalize_view_category(raw_cat) {
                    Ok(norm) => spec.category = Some(norm),
                    Err(e) => return err_resp(StatusCode::BAD_REQUEST, e),
                }
            }

            let owner_ws = if parsed.namespace == "ws" {
                match state.store.get_workstream_by_id_or_slug(&parsed.owner_slug).ok().flatten() {
                    Some(w) => Some(w),
                    None => {
                        return err_resp(
                            StatusCode::NOT_FOUND,
                            format!("workstream not found: {}", parsed.owner_slug),
                        )
                    }
                }
            } else {
                None
            };

            // Serialize `view put` against concurrent `data put` / Data Plane commits so assertions
            // verified during publish always match the committed input dataset revisions.
            let _data_guard = state.data_put_lock.lock().await;
            let existing = state
                .store
                .get_recipe_by_id_or_uri(&parsed.uri)
                .ok()
                .flatten()
                .filter(|r| r.tier == VIEW_TIER_V1);
            let resetting_inactive = existing
                .as_ref()
                .is_some_and(|e| matches!(e.verification_status.as_str(), "archived" | "deprecated"));
            let existing_active = existing.as_ref().filter(|_| !resetting_inactive);
            let linked_ws = if parsed.namespace == "ws" {
                owner_ws.clone()
            } else {
                match resolve_shared_view_workstream(
                    &state.store,
                    req.workstream.as_deref(),
                    existing_active,
                    ctx_ws.as_ref(),
                ) {
                    Ok(w) => w,
                    Err(resp) => return resp,
                }
            };
            if spec.category.is_none() {
                spec.category = existing_active
                    .and_then(|e| e.provenance.get("category").and_then(Value::as_str))
                    .and_then(|s| normalize_view_category(s).ok());
            }

            let target_scope = req
                .scope
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty() && *s != "all")
                .map(ToString::to_string)
                .or_else(|| owner_ws.as_ref().map(|w| w.scope_id.clone()))
                .or_else(|| {
                    existing
                        .as_ref()
                        .filter(|_| !resetting_inactive)
                        .map(|e| e.scope_id.clone())
                })
                .unwrap_or_else(|| DEFAULT_SCOPE_ID.to_string());

            if let Some(ref ex) = existing.as_ref().filter(|_| !resetting_inactive) {
                if ex.scope_id != target_scope {
                    return err_resp(
                        StatusCode::FORBIDDEN,
                        format!(
                            "cannot overwrite active view '{}' owned by scope '{}' from scope '{}'",
                            parsed.uri, ex.scope_id, target_scope
                        ),
                    );
                }
            }

            let mut spec_val = serde_json::to_value(&spec).expect("serialize ViewSpec value");
            let mut title = spec
                .title
                .clone()
                .or_else(|| existing.as_ref().map(|e| e.title.clone()))
                .unwrap_or_else(|| parsed.name.clone());
            let mut description = spec
                .description
                .clone()
                .or_else(|| existing.as_ref().map(|e| e.description.clone()))
                .unwrap_or_default();
            if let Err(r) = guard_json_value(&state, &mut spec_val)
                .and_then(|_| guard_fields_mut(&state, &mut [&mut title, &mut description]))
            {
                return r;
            }
            let spec: ViewSpec =
                serde_json::from_value(spec_val).expect("deserialize sanitized ViewSpec");

            let empty_overrides = BTreeMap::new();
            let sources = match resolve_view_inputs(
                &state,
                &spec,
                &target_scope,
                owner_ws.as_ref().map(|w| w.slug.as_str()).or(bound_slug),
                &empty_overrides,
            )
            .await
            {
                Ok(s) => s,
                Err(rep) => return validation_err_resp(rep),
            };

            let old_spec_for_ratchet = existing
                .as_ref()
                .filter(|_| !resetting_inactive)
                .and_then(|e| validate_view_spec_str(&e.body, parsed.default_mount).ok().map(|(s, _)| s));
            let next_ver = match existing.as_ref().filter(|_| !resetting_inactive) {
                Some(e) => e.version + 1,
                None => 1,
            };

            let canonical_body = serde_json::to_string_pretty(&spec).expect("serialize ViewSpec");
            let temp_rev = blake3::hash(canonical_body.as_bytes()).to_hex()[..16].to_string();
            let snap = match compile_and_run_view(
                &parsed.uri,
                &title,
                &description,
                next_ver,
                &temp_rev,
                &spec,
                &sources,
                old_spec_for_ratchet.as_ref(),
            )
            .await
            {
                Ok(s) => s,
                Err(rep) => return validation_err_resp(rep),
            };

            if !snap.passed {
                let mut fail_diags = Vec::new();
                for (qname, qsnap) in &snap.queries {
                    for a in &qsnap.assertions {
                        if !a.passed && a.severity == AssertionSeverity::Error {
                            fail_diags.push(ViewDiagnostic {
                                severity: "error".into(),
                                code: "ASSERTION_FAILED_ON_PUT".into(),
                                path: format!("$.queries.{}.assertions", qname),
                                message: format!("Error assertion '{}' failed: {}", a.id, a.detail),
                                allowed: Vec::new(),
                                available_columns: Vec::new(),
                                did_you_mean: None,
                                fix_hint: Some(
                                    "All `severity: \"error\"` assertions and derived invariants (`row_key`, `base_coverage`) must pass on current data before publishing."
                                        .into(),
                                ),
                                example: None,
                            });
                        }
                    }
                }
                return validation_err_resp(ViewValidationReport::from_issues(fail_diags));
            }

            // Hard governance guard: forbid mirroring identical input datasets across @shared/* and @ws/*
            let input_uris: Vec<String> = sources.iter().map(|s| s.asset_uri.clone()).collect();
            let active_peers = state.store.list_views(&ScopeFilter::All, false).unwrap_or_default();
            if let Some(mirror_diag) = check_cross_mount_mirror_conflict(
                &parsed.uri,
                &title,
                linked_ws.as_ref().map(|w| w.id.as_str()),
                &input_uris,
                &active_peers,
            ) {
                return validation_err_resp(ViewValidationReport::from_issues(vec![mirror_diag]));
            }

            // Soft governance warning if another active view already monitors the same primary input
            let primary_in = &input_uris[0];
            for peer in &active_peers {
                if peer.uri != parsed.uri && peer.input_assets.first() == Some(primary_in) {
                    warnings.push(ViewDiagnostic {
                        severity: "warning".into(),
                        code: "DUPLICATE_PRIMARY_INPUT_VIEW".into(),
                        path: "$.inputs".into(),
                        message: format!(
                            "Active view '{}' already monitors primary dataset '{}'; prefer evolving existing views over proliferating duplicates.",
                            peer.uri, primary_in
                        ),
                        allowed: Vec::new(),
                        available_columns: Vec::new(),
                        did_you_mean: None,
                        fix_hint: Some(
                            "Never mirror the same datasets in both @shared/* and @ws/* — publish a single @shared/* view with `--workstream <slug>` (or link an existing one via `chaosfold view classify <uri> --workstream <slug>`) so it renders in both Top-Bar Views and the Workstream Views tab."
                                .into(),
                        ),
                        example: None,
                    });
                    break;
                }
            }
            warnings.extend(lint_view_visual_quality(&spec));

            let id = existing
                .as_ref()
                .map(|e| e.id.clone())
                .unwrap_or_else(|| format!("rcp_{}", new_ulid()));
            let mut prev_versions: Vec<Value> = existing
                .as_ref()
                .filter(|_| !resetting_inactive)
                .and_then(|e| e.provenance.get("versions").and_then(|v| v.as_array()))
                .cloned()
                .unwrap_or_default();
            let now = now_utc_rfc3339();
            prev_versions.push(json!({
                "version": next_ver,
                "updated_at": now,
                "body": canonical_body,
            }));
            if prev_versions.len() > 5 {
                let drop_n = prev_versions.len() - 5;
                prev_versions.drain(0..drop_n);
            }

            let mut assertions_flat = Vec::new();
            for (qname, qspec) in &spec.queries {
                for a in &qspec.assertions {
                    assertions_flat.push(json!({ "query": qname, "assertion": a }));
                }
            }
            let prov = json!({
                "mount": spec.mount.as_str(),
                "category": spec.category,
                "workstream_id": linked_ws.as_ref().map(|w| &w.id),
                "workstream_slug": linked_ws.as_ref().map(|w| &w.slug),
                "input_aliases": spec.inputs,
                "versions": prev_versions,
            });
            let op = OpPayload::RecipeUpsert {
                id: id.clone(),
                uri: parsed.uri.clone(),
                title: title.clone(),
                description: description.clone(),
                tier: VIEW_TIER_V1.into(),
                version: next_ver,
                body: canonical_body,
                input_assets: input_uris.clone(),
                output_asset: String::new(),
                assertions: Value::Array(assertions_flat),
                provenance: prov,
                verification_status: "verified".into(),
                timestamp: now.clone(),
            };
            state
                .store
                .commit_ops(
                    actor_from_headers(&headers, "api"),
                    Some(&target_scope),
                    vec![op],
                )
                .expect("commit chaosfold view put");
            let _ = state.store.update_recipe_run_status_local(
                &id,
                &snap.generated_at,
                &format!("passed#{}", snap.fingerprint),
            );
            let _ = state.store.clear_session_unlinked_datasets(
                session_id_from_headers(&headers).as_deref(),
                cwd_from_headers(&headers).as_deref(),
                &input_uris,
            );
            mark_persisted_from_headers(&state, &headers);
            state.emit(
                "view_updated",
                &id,
                linked_ws.as_ref().map(|w| w.id.clone()),
                None,
            );
            let saved = state
                .store
                .get_recipe_by_id_or_uri(&id)
                .ok()
                .flatten()
                .expect("saved view");
            let mut snap = snap;
            snap.updated_at = effective_view_updated_at(&state.store, &saved);
            Json(json!({
                "status": "ok",
                "view": format_view_summary(&state.store, &saved),
                "warnings": warnings,
                "snapshot": snap,
            }))
            .into_response()
        }
        "classify" => {
            let mut planned: Vec<(RecipeRecord, Option<String>, Option<Option<Workstream>>)> =
                Vec::new();
            if let Some(rc) = req.rename_category.as_ref() {
                let from = match normalize_view_category(&rc.from) {
                    Ok(v) => v,
                    Err(e) => return err_resp(StatusCode::BAD_REQUEST, e),
                };
                let to = match normalize_view_category(&rc.to) {
                    Ok(v) => v,
                    Err(e) => return err_resp(StatusCode::BAD_REQUEST, e),
                };
                let prefix = format!("{}/", from);
                for v in state
                    .store
                    .list_views(&ScopeFilter::All, false)
                    .unwrap_or_default()
                {
                    let (_, eff) = effective_view_category(&v);
                    let next_opt = if eff == from {
                        Some(to.clone())
                    } else if let Some(rest) = eff.strip_prefix(&prefix) {
                        Some(format!("{}/{}", to, rest))
                    } else {
                        None
                    };
                    if let Some(next_raw) = next_opt {
                        let norm = match normalize_view_category(&next_raw) {
                            Ok(n) => n,
                            Err(e) => return err_resp(StatusCode::BAD_REQUEST, e),
                        };
                        planned.push((v, Some(norm), None));
                    }
                }
            } else if !req.items.is_empty() {
                for it in &req.items {
                    let norm_cat = match normalize_view_category(&it.category) {
                        Ok(c) => c,
                        Err(e) => return err_resp(StatusCode::BAD_REQUEST, e),
                    };
                    let view =
                        match resolve_existing_view(&state.store, Some(&it.target), bound_slug) {
                            Ok(v) => v,
                            Err(resp) => return resp,
                        };
                    planned.push((view, Some(norm_cat), None));
                }
            } else {
                let raw_target = req.target.as_deref().map(str::trim).filter(|s| !s.is_empty());
                let raw_cat = req.category.as_deref().map(str::trim).filter(|s| !s.is_empty());
                let raw_ws = req.workstream.as_deref().map(str::trim).filter(|s| !s.is_empty());
                if raw_target.is_none() || (raw_cat.is_none() && raw_ws.is_none()) {
                    return err_resp(
                        StatusCode::BAD_REQUEST,
                        "`classify` requires `target` + (`category` and/or `workstream`), `items`, or `rename_category`",
                    );
                }
                let view = match resolve_existing_view(&state.store, raw_target, bound_slug) {
                    Ok(v) => v,
                    Err(resp) => return resp,
                };
                let cat_opt = match raw_cat {
                    Some(c) => match normalize_view_category(c) {
                        Ok(norm) => Some(norm),
                        Err(e) => return err_resp(StatusCode::BAD_REQUEST, e),
                    },
                    None => None,
                };
                let ws_opt = if let Some(ws_str) = raw_ws {
                    if view.uri.starts_with("view://shared/") {
                        match resolve_shared_view_workstream(&state.store, Some(ws_str), None, None)
                        {
                            Ok(w) => Some(w),
                            Err(resp) => return resp,
                        }
                    } else if cat_opt.is_none() {
                        return err_resp(
                            StatusCode::BAD_REQUEST,
                            "`@ws/*` views are already owned by their URI workstream; pass `--category` to reclassify, or target a `@shared/*` view to attach/detach `--workstream`",
                        );
                    } else {
                        None
                    }
                } else {
                    None
                };
                planned.push((view, cat_opt, ws_opt));
            }

            let mut scoped_ops: Vec<(String, OpPayload)> = Vec::with_capacity(planned.len());
            let mut emit_list: Vec<(String, Option<String>)> = Vec::with_capacity(planned.len());
            let mut updated_items: Vec<Value> = Vec::with_capacity(planned.len());
            for (view, mut new_cat, new_ws) in planned {
                if let Err(r) = guard_opt_mut(&state, &mut new_cat) {
                    return r;
                }
                let mut prov_map = view
                    .provenance
                    .as_object()
                    .cloned()
                    .unwrap_or_default();
                let mut body_obj = serde_json::from_str::<serde_json::Map<String, Value>>(&view.body)
                    .unwrap_or_default();
                if let Some(ref c) = new_cat {
                    prov_map.insert("category".into(), json!(c));
                    body_obj.insert("category".into(), json!(c));
                }
                if let Some(ref ws_change) = new_ws {
                    match ws_change {
                        Some(w) => {
                            prov_map.insert("workstream_id".into(), json!(w.id));
                            prov_map.insert("workstream_slug".into(), json!(w.slug));
                        }
                        None => {
                            prov_map.insert("workstream_id".into(), Value::Null);
                            prov_map.insert("workstream_slug".into(), Value::Null);
                        }
                    }
                }
                let next_body =
                    serde_json::to_string_pretty(&Value::Object(body_obj)).expect("serialize body");
                let ws_id = prov_map
                    .get("workstream_id")
                    .and_then(Value::as_str)
                    .map(ToString::to_string);
                let ws_slug = prov_map
                    .get("workstream_slug")
                    .and_then(Value::as_str)
                    .map(ToString::to_string);
                let eff_cat = prov_map
                    .get("category")
                    .and_then(Value::as_str)
                    .map(ToString::to_string);
                let op = OpPayload::RecipeUpsert {
                    id: view.id.clone(),
                    uri: view.uri.clone(),
                    title: view.title.clone(),
                    description: view.description.clone(),
                    tier: VIEW_TIER_V1.into(),
                    version: view.version + 1,
                    body: next_body,
                    input_assets: view.input_assets.clone(),
                    output_asset: view.output_asset.clone(),
                    assertions: view.assertions.clone(),
                    provenance: Value::Object(prov_map),
                    verification_status: view.verification_status.clone(),
                    timestamp: view.updated_at.clone(),
                };
                scoped_ops.push((view.scope_id.clone(), op));
                emit_list.push((view.id.clone(), ws_id));
                updated_items.push(json!({
                    "id": view.id,
                    "uri": view.uri,
                    "shorthand": view_shorthand_from_uri(&view.uri),
                    "category": eff_cat,
                    "workstream_slug": ws_slug,
                }));
            }
            if !scoped_ops.is_empty() {
                state
                    .store
                    .commit_scoped_ops(actor_from_headers(&headers, "api"), scoped_ops)
                    .expect("commit view classify ops");
                mark_persisted_from_headers(&state, &headers);
                for (vid, ws_id) in emit_list {
                    state.emit("view_updated", &vid, ws_id, None);
                }
            }
            Json(json!({
                "status": "ok",
                "updated": updated_items.len(),
                "items": updated_items,
            }))
            .into_response()
        }
        "disable" | "enable" | "deprecate" | "archive_broken" => {
            let act = req.action.as_str();
            if act == "archive_broken" && extensions.get::<VerifiedBrowserUiRequest>().is_none() {
                return err_resp(
                    StatusCode::FORBIDDEN,
                    "archive_broken is restricted to human clicks in the Workbench browser UI (CLI/API callers must fix failing assertions or data)",
                );
            }
            let view = match resolve_existing_view(&state.store, req.target.as_deref(), bound_slug) {
                Ok(v) => v,
                Err(resp) => return resp,
            };

            if matches!(act, "deprecate" | "disable") {
                let is_green = execute_saved_view(&state, &view)
                    .await
                    .map(|(snap, _)| snap.passed)
                    .unwrap_or(false);
                if !is_green {
                    return (
                        StatusCode::UNPROCESSABLE_ENTITY,
                        Json(json!({
                            "ok": false,
                            "error": "view_currently_failing",
                            "code": "VIEW_CURRENTLY_FAILING",
                            "uri": view.uri,
                            "message": format!(
                                "Cannot {} failing view '{}' from CLI (Red-Flip Ban). Fix the broken data/SQL first, or ask the human user to click 'Archive Broken View' in the Workbench browser UI.",
                                act, view.uri
                            ),
                        })),
                    )
                        .into_response();
                }
            }

            let target_status = match act {
                "disable" => "disabled",
                "enable" => "verified",
                "deprecate" => "deprecated",
                _ => "archived",
            };
            let now = now_utc_rfc3339();
            let mut prov: BTreeMap<String, Value> = view
                .provenance
                .as_object()
                .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
                .unwrap_or_default();
            if let Some(r) = req.reason.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                prov.insert("lifecycle_reason".into(), json!(r));
            }
            if let Some(rb) = req
                .replaced_by
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                prov.insert("replaced_by".into(), json!(rb));
            }
            prov.insert("lifecycle_updated_at".into(), json!(now));
            let prov_val = serde_json::to_value(&prov).expect("prov json");

            let mut ops = Vec::new();
            let archive_uri_opt = if act == "deprecate" || act == "archive_broken" {
                let snap_ulid = new_ulid();
                let frag = if act == "deprecate" { "deprecated" } else { "archived" };
                let snap_uri = format!("{}#{}-{}", view.uri, frag, snap_ulid);
                ops.push(OpPayload::RecipeUpsert {
                    id: format!("rcp_{}", snap_ulid),
                    uri: snap_uri.clone(),
                    title: view.title.clone(),
                    description: view.description.clone(),
                    tier: VIEW_TIER_V1.into(),
                    version: view.version,
                    body: view.body.clone(),
                    input_assets: view.input_assets.clone(),
                    output_asset: view.output_asset.clone(),
                    assertions: view.assertions.clone(),
                    provenance: prov_val.clone(),
                    verification_status: target_status.into(),
                    timestamp: now.clone(),
                });
                Some(snap_uri)
            } else {
                None
            };

            ops.push(OpPayload::RecipeUpsert {
                id: view.id.clone(),
                uri: view.uri.clone(),
                title: view.title.clone(),
                description: view.description.clone(),
                tier: VIEW_TIER_V1.into(),
                version: view.version + 1,
                body: view.body.clone(),
                input_assets: view.input_assets.clone(),
                output_asset: view.output_asset.clone(),
                assertions: view.assertions.clone(),
                provenance: prov_val,
                verification_status: target_status.into(),
                timestamp: now,
            });
            state
                .store
                .commit_ops(
                    actor_from_headers(&headers, "api"),
                    Some(&view.scope_id),
                    ops,
                )
                .expect("commit view lifecycle ops");
            mark_persisted_from_headers(&state, &headers);
            let ws_id = view
                .provenance
                .get("workstream_id")
                .and_then(|v| v.as_str())
                .map(ToString::to_string);
            state.emit("view_updated", &view.id, ws_id, None);
            Json(json!({
                "status": "ok",
                "id": view.id,
                "uri": view.uri,
                "verification_status": target_status,
                "archived_snapshot_uri": archive_uri_opt,
            }))
            .into_response()
        }
        other => err_resp(
            StatusCode::BAD_REQUEST,
            format!("unknown view action '{}'", other),
        ),
    }
}

#[cfg(test)]
mod mirror_guard_tests {
    use super::*;

    fn fake_view(uri: &str, title: &str, ws_id: Option<&str>, inputs: &[&str]) -> RecipeRecord {
        RecipeRecord {
            id: "rcp_test".into(),
            scope_id: "personal".into(),
            uri: uri.into(),
            title: title.into(),
            description: String::new(),
            tier: VIEW_TIER_V1.into(),
            version: 1,
            body: "{}".into(),
            input_assets: inputs.iter().map(|s| (*s).to_string()).collect(),
            output_asset: String::new(),
            assertions: json!([]),
            last_run_at: None,
            last_run_status: String::new(),
            provenance: json!({ "workstream_id": ws_id }),
            verification_status: "verified".into(),
            revision: "rev1".into(),
            updated_at: String::new(),
        }
    }

    #[test]
    fn cross_mount_mirror_guard_blocks_mirrors_and_allows_distinct_slices() {
        let shared_cockpit = fake_view(
            "view://shared/ops/service_cockpit",
            "Service Ops Cockpit",
            Some("ws_ops"),
            &["data://shared/ops/metrics", "data://shared/ops/alerts"],
        );
        let shared_single = fake_view(
            "view://shared/ops/slo_summary",
            "SLO Board",
            None,
            &["data://shared/ops/slo_table"],
        );
        let ws_single = fake_view(
            "view://ws/alpha/board",
            "Alpha Board",
            Some("ws_alpha"),
            &["data://shared/ops/alpha_table"],
        );
        let peers = vec![shared_cockpit, shared_single, ws_single];

        // Self-update & same-namespace sibling are allowed
        assert!(check_cross_mount_mirror_conflict(
            "view://shared/ops/service_cockpit",
            "Service Ops Cockpit",
            Some("ws_ops"),
            &[
                "data://shared/ops/metrics".into(),
                "data://shared/ops/alerts".into()
            ],
            &peers,
        )
        .is_none());
        assert!(check_cross_mount_mirror_conflict(
            "view://shared/ops/service_v2",
            "Service Ops Cockpit",
            Some("ws_ops"),
            &[
                "data://shared/ops/metrics".into(),
                "data://shared/ops/alerts".into()
            ],
            &peers,
        )
        .is_none());

        // Distinct input set across mounts is allowed (soft warning handles primary overlap)
        assert!(check_cross_mount_mirror_conflict(
            "view://ws/ops/metrics_only",
            "Ops Metrics Study",
            Some("ws_ops"),
            &["data://shared/ops/metrics".into()],
            &peers,
        )
        .is_none());

        // Single-input @ws/* with distinct workstream & distinct title vs unlinked @shared/* is allowed
        assert!(check_cross_mount_mirror_conflict(
            "view://ws/other/deep_dive",
            "Q4 Deep Dive",
            Some("ws_other"),
            &["data://shared/ops/slo_table".into()],
            &peers,
        )
        .is_none());

        // Cross-mount exact mirror (@shared -> @ws) is blocked with classify fix hint
        let err_ws = check_cross_mount_mirror_conflict(
            "view://ws/ops/cockpit",
            "Ops Mirror",
            Some("ws_ops"),
            &[
                "data://shared/ops/alerts".into(),
                "data://shared/ops/metrics".into()
            ],
            &peers,
        )
        .expect("should block @shared -> @ws exact mirror");
        assert_eq!(err_ws.code, "CROSS_MOUNT_MIRROR_VIEW");
        assert!(err_ws.fix_hint.unwrap().contains("chaosfold view classify"));

        // Reverse cross-mount exact mirror (@ws -> @shared) is blocked with deprecate fix hint
        let err_shared = check_cross_mount_mirror_conflict(
            "view://shared/ops/alpha_board",
            "Alpha Board",
            Some("ws_alpha"),
            &["data://shared/ops/alpha_table".into()],
            &peers,
        )
        .expect("should block @ws -> @shared exact mirror");
        assert_eq!(err_shared.code, "CROSS_MOUNT_MIRROR_VIEW");
        assert!(err_shared.fix_hint.unwrap().contains("chaosfold view deprecate"));
    }
}
