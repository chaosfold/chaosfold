use super::gate::InMemoryDatasetCandidate;
use super::taxonomy::{
    effective_view_updated_at, is_inactive_status, resolve_existing_view,
    validation_err_resp_for_view, view_workstream_slug,
};
use super::{HandlerResult, RunViewQueryParams};
use crate::data_handlers::{
    materialize_data_artifact_version, parse_data_uri, resolve_artifact_publication_identity,
    resolve_context_workstream,
};
use crate::handlers::{err_resp, reconcile_scope_aliases, DaemonRequestContext};
use crate::state::{AppState, SpaceState};
use axum::extract::{Path as AxumPath, Query};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use kernel_app::common::{CallerReadCap, ScopeIntersection, ScopePreset};
use kernel_core::models::{AssetRecord, RecipeRecord, Workstream};
use kernel_core::scope::{build_scope_filter, is_scope_filter_keyword, ScopeFilter};
use kernel_core::view::{
    validate_view_spec_str, ViewDiagnostic, ViewMount, ViewSpec, ViewValidationReport,
};
use kernel_data::view_engine::{
    compile_and_run_view, ViewInputSource, ViewSnapshot, ViewSourceData,
};
use kernel_data::AnalyticalFormat;
use kernel_store::dataset::{DatasetKind, DatasetView};
use kernel_store::{RevisionCheck, RevisionTarget, Store};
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

enum EffectiveInputScope {
    Empty,
    Allowed(ScopeFilter),
}

impl EffectiveInputScope {
    fn matches(&self, scope_id: &str) -> bool {
        match self {
            Self::Empty => false,
            Self::Allowed(filter) => filter.matches(scope_id),
        }
    }
}

fn validate_input_asset(
    alias: &str,
    asset: &AssetRecord,
    eff_kind: &str,
    view_scope: &str,
    allowed_scope: &EffectiveInputScope,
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
    if !allowed_scope.matches(&asset.scope_id) {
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
) -> Result<AssetRecord, (Box<ViewDiagnostic>, Option<RevisionCheck>)> {
    match state.store.get_asset(base_uri) {
        Ok(Some(asset)) => Ok(asset),
        Ok(None) => Err((
            Box::new(input_error_diag(
                alias,
                "MISSING_INPUT_DATASET",
                format!("Input dataset '{}' does not exist.", base_uri),
                Vec::new(),
                Some(format!("Create '{}' via `chaosfold data put` first.", base_uri)),
            )),
            Some(RevisionCheck {
                target: RevisionTarget::Asset(base_uri.to_string()),
                expected_revision: String::new(),
            }),
        )),
        Err(err) => Err((
            Box::new(input_error_diag(
                alias,
                "INPUT_STORE_ERROR",
                format!("Failed to load input dataset '{}': {}", base_uri, err),
                Vec::new(),
                None,
            )),
            None,
        )),
    }
}

fn resolve_in_memory_view_input(
    state: &AppState,
    alias: &str,
    base_uri: String,
    view_scope: &str,
    allowed_scope: &EffectiveInputScope,
    cand: &InMemoryDatasetCandidate<'_>,
) -> Result<(ViewInputSource, Option<RevisionCheck>), (Box<ViewDiagnostic>, Option<RevisionCheck>)> {
    let cand_scope = state
        .store
        .try_resolve_canonical_scope(cand.scope_id)
        .map_err(|e| {
            (
                Box::new(input_error_diag(
                    alias,
                    "INPUT_STORE_ERROR",
                    format!("Failed to resolve scope for '{}': {}", cand.base_uri, e),
                    Vec::new(),
                    None,
                )),
                None,
            )
        })?;
    if !allowed_scope.matches(&cand_scope) {
        return Err((
            Box::new(input_error_diag(
                alias,
                "INPUT_SCOPE_FORBIDDEN",
                format!(
                    "View in scope '{}' cannot bind dataset '{}' owned by scope '{}'.",
                    view_scope, cand.base_uri, cand_scope
                ),
                Vec::new(),
                Some("Save shared cross-project datasets in `personal` scope (`@shared/...`).".into()),
            )),
            None,
        ));
    }
    Ok((
        ViewInputSource {
            alias: alias.to_string(),
            asset_uri: base_uri,
            version: cand.next_version.to_string(),
            blake3_hash: cand.blake3.to_string(),
            data: ViewSourceData::ParquetBytes(cand.plain_bytes.to_vec()),
        },
        None,
    ))
}

async fn resolve_single_view_input(
    state: &AppState,
    alias: &str,
    raw_uri: &str,
    view_scope: &str,
    allowed_scope: &EffectiveInputScope,
    bound_slug: Option<&str>,
    in_memory_overrides: &BTreeMap<&str, &InMemoryDatasetCandidate<'_>>,
) -> Result<(ViewInputSource, Option<RevisionCheck>), (Box<ViewDiagnostic>, Option<RevisionCheck>)> {
    let p_data = parse_data_uri(raw_uri, bound_slug).map_err(|e| {
        (
            Box::new(input_error_diag(
                alias,
                "INVALID_INPUT_URI",
                e.to_string(),
                Vec::new(),
                Some("Use `data://shared/<domain>/<table>` or `data://ws/<slug>/<table>`.".into()),
            )),
            None,
        )
    })?;

    if let (true, Some(cand)) = (
        p_data.version.is_none(),
        in_memory_overrides.get(p_data.base_uri.as_str()),
    ) {
        return resolve_in_memory_view_input(
            state,
            alias,
            p_data.base_uri,
            view_scope,
            allowed_scope,
            cand,
        );
    }

    let asset = load_input_asset_for_view(state, alias, &p_data.base_uri)?;
    let rev_check = RevisionCheck {
        target: RevisionTarget::Asset(asset.id.clone()),
        expected_revision: asset.revision.clone(),
    };
    let (eff_ver, blake3_hash, eff_kind) =
        resolve_view_input_publication(&asset, p_data.version.as_deref());
    if let Err(diag) = validate_input_asset(alias, &asset, &eff_kind, view_scope, allowed_scope) {
        return Err((diag, Some(rev_check)));
    }
    let local_path = match materialize_data_artifact_version(state, &asset, p_data.version.as_deref())
        .await
    {
        Ok(p) => p,
        Err(e) => {
            return Err((
                Box::new(input_error_diag(
                    alias,
                    "INPUT_HYDRATION_FAILED",
                    format!("Failed to materialize '{}': {}", asset.uri, e),
                    Vec::new(),
                    None,
                )),
                Some(rev_check),
            ));
        }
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

/// Canonicalize all shorthand (`@ws/*`, `@shared/*`) entries in `spec.inputs` into explicit
/// `data://...` URIs (preserving `@version`/`@pub_id` pins) BEFORE evaluation and persistence so
/// later `view classify --workstream <other>` or runtime execution can never silently retarget
/// inputs to a different workstream's dataset (`S5_06`).
pub(super) fn canonicalize_view_spec_inputs(
    spec: &mut ViewSpec,
    ws_slug: Option<&str>,
) -> Result<(), ViewValidationReport> {
    let mut diags = Vec::new();
    for (alias, raw_uri) in spec.inputs.iter_mut() {
        match parse_data_uri(raw_uri, ws_slug) {
            Ok(parsed) => {
                *raw_uri = match parsed.version {
                    Some(v) => format!("{}@{}", parsed.base_uri, v),
                    None => parsed.base_uri,
                };
            }
            Err(e) => {
                diags.push(input_error_diag(
                    alias,
                    "INVALID_INPUT_URI",
                    e.to_string(),
                    Vec::new(),
                    Some("Use `data://shared/<domain>/<table>` or `data://ws/<slug>/<table>`.".into()),
                ));
            }
        }
    }
    if !diags.is_empty() {
        return Err(ViewValidationReport::from_issues(diags));
    }
    Ok(())
}

/// Single semantic authority for resolving the canonical target scope of a view across both
/// `view put` and `view check` (ignoring query-filter keywords like `project`/`layered`/`all`,
/// inheriting `owner_ws.scope_id` for `@ws/*` views, then existing active view scope, then fallback).
pub(super) fn resolve_view_target_scope(
    store: &Store,
    req_scope: Option<&str>,
    owner_ws: Option<&Workstream>,
    existing_active: Option<&RecipeRecord>,
    fallback_scope: &str,
) -> String {
    let raw = req_scope
        .map(str::trim)
        .filter(|s| !s.is_empty() && !is_scope_filter_keyword(s))
        .or_else(|| owner_ws.map(|w| w.scope_id.as_str()))
        .or_else(|| existing_active.map(|e| e.scope_id.as_str()))
        .unwrap_or(fallback_scope);
    store.resolve_canonical_scope(raw)
}

/// Parse a previously stored ViewSpec and canonicalize any legacy shorthand `@ws/*` / `@shared/*`
/// inputs against the view's original workstream provenance before Red-Flip Ban comparison so
/// updating legacy views never triggers false retargeting diagnostics.
pub(super) fn load_canonicalized_old_view_spec(
    existing: &RecipeRecord,
    default_mount: ViewMount,
) -> Result<ViewSpec, ViewValidationReport> {
    let (mut old_spec, _) = validate_view_spec_str(&existing.body, default_mount)?;
    let orig_ws_slug = view_workstream_slug(existing);
    for raw_uri in old_spec.inputs.values_mut() {
        if let Ok(parsed) = parse_data_uri(raw_uri, orig_ws_slug) {
            *raw_uri = match parsed.version {
                Some(v) => format!("{}@{}", parsed.base_uri, v),
                None => parsed.base_uri,
            };
        }
    }
    Ok(old_spec)
}

fn compute_effective_input_scope(
    state: &AppState,
    view_scope: &str,
    caller_cap: Option<&CallerReadCap>,
) -> Result<EffectiveInputScope, Box<ViewDiagnostic>> {
    let view_owner_filter = state
        .store
        .try_resolve_scope_filter(build_scope_filter(
            view_scope,
            state.store.live_config().scope_mode,
            None,
        ))
        .map_err(|e| {
            Box::new(input_error_diag(
                "*",
                "INPUT_STORE_ERROR",
                format!("Failed to resolve view scope '{}': {}", view_scope, e),
                Vec::new(),
                None,
            ))
        })?;
    let Some(cap) = caller_cap else {
        return Ok(EffectiveInputScope::Allowed(view_owner_filter));
    };
    match cap.intersect(&state.store, &view_owner_filter) {
        Ok(ScopeIntersection::Allowed(eff)) => Ok(EffectiveInputScope::Allowed(eff.filter().clone())),
        Ok(ScopeIntersection::Empty) => Ok(EffectiveInputScope::Empty),
        Err(e) => Err(Box::new(input_error_diag(
            "*",
            "INPUT_STORE_ERROR",
            format!("Failed to intersect caller scope with view scope '{}': {}", view_scope, e),
            Vec::new(),
            None,
        ))),
    }
}

async fn resolve_view_inputs_with_observed_checks(
    state: &AppState,
    spec: &ViewSpec,
    view_scope: &str,
    caller_cap: Option<&CallerReadCap>,
    bound_slug: Option<&str>,
    in_memory_overrides: &BTreeMap<&str, &InMemoryDatasetCandidate<'_>>,
) -> Result<(Vec<ViewInputSource>, Vec<RevisionCheck>), Box<(ViewValidationReport, Vec<RevisionCheck>)>> {
    let allowed_scope = match compute_effective_input_scope(state, view_scope, caller_cap) {
        Ok(s) => s,
        Err(diag) => {
            return Err(Box::new((
                ViewValidationReport::from_issues(vec![*diag]),
                Vec::new(),
            )));
        }
    };
    let mut sources = Vec::with_capacity(spec.inputs.len());
    let mut rev_checks: Vec<RevisionCheck> = Vec::with_capacity(spec.inputs.len());
    let mut issues = Vec::new();
    let mut push_unique_check = |chk: RevisionCheck| {
        if !rev_checks.iter().any(|c| c.target == chk.target) {
            rev_checks.push(chk);
        }
    };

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
                    push_unique_check(chk);
                }
            }
            Err((diag, chk_opt)) => {
                if let Some(chk) = chk_opt {
                    push_unique_check(chk);
                }
                issues.push(*diag);
            }
        }
    }

    if !issues.is_empty() {
        return Err(Box::new((ViewValidationReport::from_issues(issues), rev_checks)));
    }
    Ok((sources, rev_checks))
}

pub(super) async fn resolve_view_inputs_with_checks(
    state: &AppState,
    spec: &ViewSpec,
    view_scope: &str,
    caller_cap: Option<&CallerReadCap>,
    bound_slug: Option<&str>,
    in_memory_overrides: &BTreeMap<&str, &InMemoryDatasetCandidate<'_>>,
) -> Result<(Vec<ViewInputSource>, Vec<RevisionCheck>), ViewValidationReport> {
    resolve_view_inputs_with_observed_checks(
        state,
        spec,
        view_scope,
        caller_cap,
        bound_slug,
        in_memory_overrides,
    )
    .await
    .map_err(|b| b.0)
}

pub(super) async fn resolve_view_inputs(
    state: &AppState,
    spec: &ViewSpec,
    view_scope: &str,
    caller_cap: Option<&CallerReadCap>,
    bound_slug: Option<&str>,
    in_memory_overrides: &BTreeMap<&str, &InMemoryDatasetCandidate<'_>>,
) -> Result<Vec<ViewInputSource>, ViewValidationReport> {
    resolve_view_inputs_with_checks(
        state,
        spec,
        view_scope,
        caller_cap,
        bound_slug,
        in_memory_overrides,
    )
    .await
    .map(|(sources, _)| sources)
}

pub(super) async fn eval_saved_view_spec_with_observed_checks(
    state: &AppState,
    view: &RecipeRecord,
    spec: &ViewSpec,
    caller_cap: Option<&CallerReadCap>,
) -> Result<(ViewSnapshot, Vec<RevisionCheck>), Box<(ViewValidationReport, Vec<RevisionCheck>)>> {
    let ws_slug = view_workstream_slug(view);
    let empty_overrides = BTreeMap::new();
    let (sources, rev_checks) = resolve_view_inputs_with_observed_checks(
        state,
        spec,
        &view.scope_id,
        caller_cap,
        ws_slug,
        &empty_overrides,
    )
    .await?;
    let snap = match compile_and_run_view(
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
    {
        Ok(mut snap) => {
            let eff_scope = caller_cap
                .map(CallerReadCap::filter)
                .unwrap_or(&ScopeFilter::All);
            snap.updated_at = effective_view_updated_at(&state.store, view, eff_scope);
            snap
        }
        Err(rep) => return Err(Box::new((rep, rev_checks))),
    };
    Ok((snap, rev_checks))
}

pub(super) async fn eval_saved_view_spec_with_checks(
    state: &AppState,
    view: &RecipeRecord,
    spec: &ViewSpec,
    caller_cap: Option<&CallerReadCap>,
) -> Result<(ViewSnapshot, Vec<RevisionCheck>), ViewValidationReport> {
    eval_saved_view_spec_with_observed_checks(state, view, spec, caller_cap)
        .await
        .map_err(|b| b.0)
}

pub(super) async fn eval_saved_view_spec(
    state: &AppState,
    view: &RecipeRecord,
    spec: &ViewSpec,
    caller_cap: Option<&CallerReadCap>,
) -> Result<ViewSnapshot, ViewValidationReport> {
    eval_saved_view_spec_with_checks(state, view, spec, caller_cap)
        .await
        .map(|(snap, _)| snap)
}

pub(super) async fn execute_saved_view_with_checks(
    state: &AppState,
    view: &RecipeRecord,
    allow_inactive: bool,
    caller_cap: Option<&CallerReadCap>,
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
        .map_err(|rep| Box::new(validation_err_resp_for_view(rep, view)))?;
    let (snap, rev_checks) = eval_saved_view_spec_with_checks(state, view, &spec, caller_cap)
        .await
        .map_err(|rep| Box::new(validation_err_resp_for_view(rep, view)))?;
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
    caller_cap: Option<&CallerReadCap>,
) -> HandlerResult<(ViewSnapshot, ViewSpec)> {
    execute_saved_view_with_checks(state, view, false, caller_cap)
        .await
        .map(|(snap, spec, _)| (snap, spec))
}

pub async fn run_view_query(
    SpaceState(state): SpaceState,
    req_ctx: DaemonRequestContext,
    Query(q): Query<RunViewQueryParams>,
) -> Response {
    let req_scope = match reconcile_scope_aliases(q.scope, q.scope_id) {
        Ok(s) => s,
        Err(resp) => return *resp,
    };
    let cap = match req_ctx
        .resolve_scope_cap(&state, ScopePreset::CollectionRead, req_scope.as_deref())
        .await
    {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    let ctx_ws = resolve_context_workstream(
        &state,
        &req_ctx,
        q.workstream.as_deref(),
        cap.active_scope(),
        cap.read_filter(),
    );
    let bound_slug = ctx_ws.as_ref().map(|w| w.slug.as_str());
    let view = match resolve_existing_view(&state.store, q.target.as_deref(), bound_slug) {
        Ok(v) => v,
        Err(resp) => return *resp,
    };
    if !cap.read_cap().matches(&view.scope_id) {
        return err_resp(
            StatusCode::FORBIDDEN,
            format!(
                "view '{}' owned by scope '{}' is outside requested scope",
                view.uri, view.scope_id
            ),
        );
    }
    match execute_saved_view(&state, &view, Some(cap.read_cap())).await {
        Ok((snap, _)) => Json(snap).into_response(),
        Err(resp) => *resp,
    }
}

pub async fn run_view_by_id(
    SpaceState(state): SpaceState,
    req_ctx: DaemonRequestContext,
    AxumPath(id): AxumPath<String>,
    Query(mut q): Query<RunViewQueryParams>,
) -> Response {
    q.target = Some(id);
    run_view_query(SpaceState(state), req_ctx, Query(q)).await
}
