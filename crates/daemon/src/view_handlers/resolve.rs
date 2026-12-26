use super::gate::InMemoryDatasetCandidate;
use super::taxonomy::{
    effective_view_updated_at, is_inactive_status, resolve_existing_view, validation_err_resp,
    view_workstream_slug,
};
use super::{HandlerResult, RunViewQueryParams};
use crate::data_handlers::{
    materialize_data_artifact_version, parse_data_uri, resolve_artifact_publication_identity,
    resolve_context_workstream,
};
use crate::handlers::{err_resp, resolve_read_scope};
use crate::state::{AppState, SpaceState};
use axum::extract::{Path as AxumPath, Query};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use kernel_core::models::{AssetRecord, RecipeRecord};
use kernel_core::scope::{build_scope_filter, ScopeFilter};
use kernel_core::view::{
    validate_view_spec_str, ViewDiagnostic, ViewMount, ViewSpec, ViewValidationReport,
};
use kernel_data::view_engine::{
    compile_and_run_view, ViewInputSource, ViewSnapshot, ViewSourceData,
};
use kernel_data::AnalyticalFormat;
use kernel_store::dataset::{DatasetKind, DatasetView};
use kernel_store::{RevisionCheck, RevisionTarget};
use std::collections::BTreeMap;

fn input_error_diag(
    alias: &str,
    code: &str,
    message: String,
    allowed: Vec<String>,
    fix_hint: Option<String>,
) -> ViewDiagnostic {
    ViewDiagnostic {
        severity: "error".into(),
        code: code.into(),
        path: format!("$.inputs.{}", alias),
        message,
        allowed,
        available_columns: Vec::new(),
        did_you_mean: None,
        fix_hint,
        example: None,
    }
}

fn validate_input_asset(
    alias: &str,
    asset: &AssetRecord,
    eff_kind: &str,
    view_scope: &str,
    allowed_scope: &ScopeFilter,
) -> Result<(), Box<ViewDiagnostic>> {
    if is_inactive_status(&asset.verification_status) {
        return Err(Box::new(input_error_diag(
            alias,
            "INACTIVE_INPUT_DATASET",
            format!(
                "Input dataset '{}' is '{}' and cannot be queried.",
                asset.uri, asset.verification_status
            ),
            Vec::new(),
            Some("Re-enable the dataset or bind an active dataset.".into()),
        )));
    }
    let ws_accessible = kernel_core::models::is_ws_data_uri(&asset.uri);
    if !ws_accessible && !allowed_scope.matches(&asset.scope_id) {
        return Err(Box::new(input_error_diag(
            alias,
            "INPUT_SCOPE_FORBIDDEN",
            format!(
                "View in scope '{}' cannot bind dataset '{}' owned by scope '{}'.",
                view_scope, asset.uri, asset.scope_id
            ),
            Vec::new(),
            Some("Save shared cross-project datasets in `personal` scope (`@shared/...`).".into()),
        )));
    }
    if eff_kind != "structured_dataset" {
        return Err(Box::new(input_error_diag(
            alias,
            "UNSUPPORTED_INPUT_KIND",
            format!(
                "Dataset '{}' has kind '{}'; `chaosfold view` SQL inputs require tabular `structured_dataset` Parquet tables.",
                asset.uri, eff_kind
            ),
            vec!["structured_dataset".into()],
            None,
        )));
    }
    Ok(())
}

fn resolve_view_input_publication(
    asset: &AssetRecord,
    requested_version: Option<&str>,
) -> (String, String, String) {
    let view = DatasetView::from_asset(asset);
    let Ok(resolved) = view.resolve_tag(requested_version) else {
        return resolve_artifact_publication_identity(asset, requested_version);
    };
    let eff_ver = requested_version
        .map(ToString::to_string)
        .unwrap_or_else(|| asset.current_version.clone());
    let hash = resolved
        .content_hash()
        .map(|h| h.as_str().to_string())
        .or_else(|| resolved.effective_blob_sha256().map(ToString::to_string))
        .unwrap_or_else(|| asset.etag.clone());
    let kind = match resolved.as_parquet() {
        Some(pq) if pq.publication().kind() == DatasetKind::StructuredParquet => {
            DatasetKind::StructuredParquet.as_str().to_string()
        }
        Some(pq) => pq.publication().kind().as_str().to_string(),
        None => resolved.kind().as_str().to_string(),
    };
    (eff_ver, hash, kind)
}

fn load_input_asset_for_view(
    state: &AppState,
    alias: &str,
    base_uri: &str,
) -> Result<AssetRecord, Box<ViewDiagnostic>> {
    match state.store.get_asset(base_uri) {
        Ok(Some(asset)) => Ok(asset),
        Ok(None) => Err(Box::new(input_error_diag(
            alias,
            "MISSING_INPUT_DATASET",
            format!("Input dataset '{}' does not exist.", base_uri),
            Vec::new(),
            Some(format!("Create '{}' via `chaosfold data put` first.", base_uri)),
        ))),
        Err(err) => Err(Box::new(input_error_diag(
            alias,
            "INPUT_STORE_ERROR",
            format!("Failed to load input dataset '{}': {}", base_uri, err),
            Vec::new(),
            None,
        ))),
    }
}

async fn resolve_single_view_input(
    state: &AppState,
    alias: &str,
    raw_uri: &str,
    view_scope: &str,
    allowed_scope: &ScopeFilter,
    bound_slug: Option<&str>,
    in_memory_overrides: &BTreeMap<&str, &InMemoryDatasetCandidate<'_>>,
) -> Result<(ViewInputSource, Option<RevisionCheck>), Box<ViewDiagnostic>> {
    let p_data = parse_data_uri(raw_uri, bound_slug).map_err(|e| {
        Box::new(input_error_diag(
            alias,
            "INVALID_INPUT_URI",
            e.to_string(),
            Vec::new(),
            Some("Use `data://shared/<domain>/<table>` or `data://ws/<slug>/<table>`.".into()),
        ))
    })?;

    if let (true, Some(cand)) = (
        p_data.version.is_none(),
        in_memory_overrides.get(p_data.base_uri.as_str()),
    ) {
        return Ok((
            ViewInputSource {
                alias: alias.to_string(),
                asset_uri: p_data.base_uri,
                version: cand.next_version.to_string(),
                blake3_hash: cand.blake3.to_string(),
                data: ViewSourceData::ParquetBytes(cand.plain_bytes.to_vec()),
            },
            None,
        ));
    }

    let asset = load_input_asset_for_view(state, alias, &p_data.base_uri)?;
    let (eff_ver, blake3_hash, eff_kind) =
        resolve_view_input_publication(&asset, p_data.version.as_deref());
    validate_input_asset(alias, &asset, &eff_kind, view_scope, allowed_scope)?;
    let local_path = materialize_data_artifact_version(state, &asset, p_data.version.as_deref())
        .await
        .map_err(|e| {
            Box::new(input_error_diag(
                alias,
                "INPUT_HYDRATION_FAILED",
                format!("Failed to materialize '{}': {}", asset.uri, e),
                Vec::new(),
                None,
            ))
        })?;
    let rev_check = RevisionCheck {
        target: RevisionTarget::Asset(asset.id.clone()),
        expected_revision: asset.revision.clone(),
    };
    Ok((
        ViewInputSource {
            alias: alias.to_string(),
            asset_uri: asset.uri.clone(),
            version: eff_ver,
            blake3_hash,
            data: ViewSourceData::File {
                path: local_path,
                format: AnalyticalFormat::Parquet,
            },
        },
        Some(rev_check),
    ))
}

pub(super) async fn resolve_view_inputs_with_checks(
    state: &AppState,
    spec: &ViewSpec,
    view_scope: &str,
    bound_slug: Option<&str>,
    in_memory_overrides: &BTreeMap<&str, &InMemoryDatasetCandidate<'_>>,
) -> Result<(Vec<ViewInputSource>, Vec<RevisionCheck>), ViewValidationReport> {
    let allowed_scope = state.store.resolve_scope_filter(build_scope_filter(
        view_scope,
        state.store.live_config().scope_mode,
        None,
    ));
    let mut sources = Vec::with_capacity(spec.inputs.len());
    let mut rev_checks = Vec::with_capacity(spec.inputs.len());
    let mut issues = Vec::new();

    for (alias, raw_uri) in &spec.inputs {
        match resolve_single_view_input(
            state,
            alias,
            raw_uri,
            view_scope,
            &allowed_scope,
            bound_slug,
            in_memory_overrides,
        )
        .await
        {
            Ok((src, chk_opt)) => {
                sources.push(src);
                if let Some(chk) = chk_opt {
                    rev_checks.push(chk);
                }
            }
            Err(diag) => issues.push(*diag),
        }
    }

    if !issues.is_empty() {
        return Err(ViewValidationReport::from_issues(issues));
    }
    Ok((sources, rev_checks))
}

pub(super) async fn resolve_view_inputs(
    state: &AppState,
    spec: &ViewSpec,
    view_scope: &str,
    bound_slug: Option<&str>,
    in_memory_overrides: &BTreeMap<&str, &InMemoryDatasetCandidate<'_>>,
) -> Result<Vec<ViewInputSource>, ViewValidationReport> {
    resolve_view_inputs_with_checks(state, spec, view_scope, bound_slug, in_memory_overrides)
        .await
        .map(|(sources, _)| sources)
}

pub(super) async fn eval_saved_view_spec_with_checks(
    state: &AppState,
    view: &RecipeRecord,
    spec: &ViewSpec,
) -> Result<(ViewSnapshot, Vec<RevisionCheck>), ViewValidationReport> {
    let ws_slug = view_workstream_slug(view);
    let empty_overrides = BTreeMap::new();
    let (sources, rev_checks) =
        resolve_view_inputs_with_checks(state, spec, &view.scope_id, ws_slug, &empty_overrides)
            .await?;
    let snap = compile_and_run_view(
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
    })?;
    Ok((snap, rev_checks))
}

pub(super) async fn eval_saved_view_spec(
    state: &AppState,
    view: &RecipeRecord,
    spec: &ViewSpec,
) -> Result<ViewSnapshot, ViewValidationReport> {
    eval_saved_view_spec_with_checks(state, view, spec)
        .await
        .map(|(snap, _)| snap)
}

pub(super) async fn execute_saved_view_with_checks(
    state: &AppState,
    view: &RecipeRecord,
    allow_inactive: bool,
) -> HandlerResult<(ViewSnapshot, ViewSpec, Vec<RevisionCheck>)> {
    if !allow_inactive && is_inactive_status(&view.verification_status) {
        return Err(Box::new(err_resp(
            StatusCode::CONFLICT,
            format!(
                "view '{}' is '{}' and cannot be executed while inactive",
                view.uri, view.verification_status
            ),
        )));
    }
    let default_mount = if view.uri.starts_with("view://ws/") {
        ViewMount::Ws
    } else {
        ViewMount::Nav
    };
    let (spec, _) = validate_view_spec_str(&view.body, default_mount)
        .map_err(|rep| Box::new(validation_err_resp(rep)))?;
    let (snap, rev_checks) = eval_saved_view_spec_with_checks(state, view, &spec)
        .await
        .map_err(|rep| Box::new(validation_err_resp(rep)))?;
    let st_label = if snap.passed { "passed" } else { "failed" };
    let token = format!("{}#{}", st_label, snap.fingerprint);
    let _ = state
        .store
        .update_recipe_run_status_local(&view.id, &view.revision, &snap.generated_at, &token);
    Ok((snap, spec, rev_checks))
}

pub(super) async fn execute_saved_view(
    state: &AppState,
    view: &RecipeRecord,
) -> HandlerResult<(ViewSnapshot, ViewSpec)> {
    execute_saved_view_with_checks(state, view, false)
        .await
        .map(|(snap, spec, _)| (snap, spec))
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
        Err(resp) => return *resp,
    };
    match execute_saved_view(&state, &view).await {
        Ok((snap, _)) => Json(snap).into_response(),
        Err(resp) => *resp,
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
