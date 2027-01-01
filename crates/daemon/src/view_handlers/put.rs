use super::resolve::{
    canonicalize_view_spec_inputs, load_canonicalized_old_view_spec,
    resolve_view_inputs_with_checks, resolve_view_target_scope,
};
use super::taxonomy::{
    effective_view_updated_at, format_view_summary, parse_mount_override, read_view_spec_payload,
    resolve_shared_view_workstream, validation_err_resp,
};
use super::commands::ViewPutCommand;
use super::HandlerResult;
use crate::handlers::{
    control_plane_err_resp, err_resp, guard_fields_mut, guard_json_value, DaemonRequestContext,
};
use crate::state::AppState;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use kernel_app::common::{CallerReadCap, ScopeIntersection};
use kernel_app::recipe::{commit_view_put, ViewPutCommitInput};
use kernel_core::branding::DEFAULT_SCOPE_ID;
use kernel_core::models::{RecipeRecord, Workstream};
use kernel_core::scope::{build_scope_filter, ScopeFilter};
use kernel_core::view::{
    lint_view_visual_quality, normalize_view_category, parse_view_uri, validate_view_spec_str,
    AssertionSeverity, ParsedViewUri, ViewDiagnostic, ViewSpec, ViewValidationReport, VIEW_TIER_V1,
};
use kernel_data::view_engine::{
    compile_and_run_view, compute_view_fingerprint, ViewInputSource, ViewSnapshot,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn check_cross_mount_mirror_conflict(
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

fn parse_and_apply_put_overrides(
    cmd: &ViewPutCommand,
    bound_slug: Option<&str>,
) -> HandlerResult<(ParsedViewUri, ViewSpec, Vec<ViewDiagnostic>)> {
    let Some(raw_target) = cmd.target.as_deref().filter(|s| !s.trim().is_empty()) else {
        return Err(Box::new(err_resp(
            StatusCode::BAD_REQUEST,
            "target (`@ws/<name>` or `view://shared/<domain>/<name>`) is required",
        )));
    };
    let parsed = parse_view_uri(raw_target, bound_slug)
        .map_err(|e| Box::new(err_resp(StatusCode::BAD_REQUEST, e)))?;
    let mount_override = parse_mount_override(cmd.mount.as_deref())?;
    let raw_spec = read_view_spec_payload(cmd.path.as_deref(), cmd.content.as_deref())?;
    let (mut spec, warnings) = validate_view_spec_str(&raw_spec, parsed.default_mount)
        .map_err(|rep| Box::new(validation_err_resp(rep)))?;
    if let Some(m) = mount_override {
        spec.mount = m;
    }
    if let Some(t) = cmd.title.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        spec.title = Some(t.to_string());
    }
    if let Some(d) = cmd
        .description
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        spec.description = Some(d.to_string());
    }
    if let Some(raw_cat) = cmd
        .category
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        spec.category = Some(
            normalize_view_category(raw_cat)
                .map_err(|e| Box::new(err_resp(StatusCode::BAD_REQUEST, e)))?,
        );
    }
    Ok((parsed, spec, warnings))
}

fn collect_assertion_put_failures(snap: &ViewSnapshot) -> Vec<ViewDiagnostic> {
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
    fail_diags
}

fn check_duplicate_primary_input_warning(
    uri: &str,
    primary_in: &String,
    active_peers: &[RecipeRecord],
    warnings: &mut Vec<ViewDiagnostic>,
) {
    for peer in active_peers {
        if peer.uri != uri && peer.input_assets.first() == Some(primary_in) {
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
}

struct EvaluatedViewPut {
    commit_input: ViewPutCommitInput,
    linked_ws_id: Option<String>,
    input_uris: Vec<String>,
    sources: Vec<ViewInputSource>,
    warnings: Vec<ViewDiagnostic>,
    snap: ViewSnapshot,
    gov_scope: ScopeFilter,
}

struct PutTargetState {
    existing: Option<RecipeRecord>,
    resetting_inactive: bool,
    expected_revision: Option<String>,
    linked_ws: Option<Workstream>,
    target_scope: String,
    gov_scope: ScopeFilter,
    spec: ViewSpec,
    title: String,
    description: String,
}

fn check_explicit_put_revision(
    cmd: &ViewPutCommand,
    existing: Option<&RecipeRecord>,
) -> HandlerResult<Option<String>> {
    if let Err(mm) = cmd.precondition.check_revision(existing.map(|e| e.revision.as_str())) {
        return Err(Box::new(control_plane_err_resp(
            kernel_app::common::ControlPlaneError::RevisionConflict {
                expected: mm.expected,
                actual: mm.actual,
                current: json!(existing),
            },
        )));
    }
    Ok(cmd.precondition.to_optional_revision())
}

fn sanitize_put_view_fields(
    state: &AppState,
    parsed: &ParsedViewUri,
    existing: Option<&RecipeRecord>,
    spec: ViewSpec,
) -> HandlerResult<(ViewSpec, String, String)> {
    let mut spec_val = serde_json::to_value(&spec).expect("serialize ViewSpec value");
    let mut title = spec
        .title
        .clone()
        .or_else(|| existing.map(|e| e.title.clone()))
        .unwrap_or_else(|| parsed.name.clone());
    let mut description = spec
        .description
        .clone()
        .or_else(|| existing.map(|e| e.description.clone()))
        .unwrap_or_default();
    guard_json_value(state, &mut spec_val)?;
    guard_fields_mut(state, &mut [&mut title, &mut description])?;
    let spec: ViewSpec = serde_json::from_value(spec_val).expect("deserialize sanitized ViewSpec");
    Ok((spec, title, description))
}

fn resolve_put_target_state(
    state: &AppState,
    cmd: &ViewPutCommand,
    parsed: &ParsedViewUri,
    mut spec: ViewSpec,
    owner_ws: Option<&Workstream>,
    ctx_ws: Option<&Workstream>,
    caller_cap: &CallerReadCap,
) -> HandlerResult<PutTargetState> {
    let existing = state
        .store
        .get_recipe_by_id_or_uri(&parsed.uri)
        .map_err(|e| Box::new(err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())))?
        .filter(|r| r.tier == VIEW_TIER_V1);
    let resetting_inactive = existing
        .as_ref()
        .is_some_and(|e| matches!(e.verification_status.as_str(), "archived" | "deprecated"));
    let existing_active = existing.as_ref().filter(|_| !resetting_inactive);
    let linked_ws = if parsed.namespace == "ws" {
        owner_ws.cloned()
    } else {
        resolve_shared_view_workstream(&state.store, cmd.workstream.as_deref(), existing_active, ctx_ws)?
    };
    if spec.category.is_none() {
        spec.category = existing_active
            .and_then(|e| e.provenance.get("category").and_then(Value::as_str))
            .and_then(|s| normalize_view_category(s).ok());
    }
    let target_scope = resolve_view_target_scope(
        &state.store,
        cmd.scope.as_deref(),
        owner_ws,
        existing_active,
        DEFAULT_SCOPE_ID,
    );
    ensure_view_scope_within_caller_cap(
        state,
        "publish",
        &parsed.uri,
        existing.as_ref(),
        &target_scope,
        owner_ws,
        linked_ws.as_ref(),
        caller_cap,
    )?;
    if let Some(ex) = existing_active {
        if state.store.resolve_canonical_scope(&ex.scope_id) != target_scope {
            return Err(Box::new(err_resp(
                StatusCode::FORBIDDEN,
                format!(
                    "cannot overwrite active view '{}' owned by scope '{}' from scope '{}'",
                    parsed.uri, ex.scope_id, target_scope
                ),
            )));
        }
    }
    let (spec, title, description) =
        sanitize_put_view_fields(state, parsed, existing.as_ref(), spec)?;
    Ok(PutTargetState {
        existing,
        resetting_inactive,
        expected_revision: None,
        linked_ws,
        target_scope,
        gov_scope: ScopeFilter::All,
        spec,
        title,
        description,
    })
}

fn compute_view_governance_scope(
    store: &kernel_store::Store,
    caller_cap: &CallerReadCap,
    target_scope: &str,
) -> HandlerResult<ScopeFilter> {
    let target_filter = build_scope_filter(target_scope, store.live_config().scope_mode, None);
    match caller_cap
        .intersect(store, &target_filter)
        .map_err(|e| Box::new(control_plane_err_resp(e)))?
    {
        ScopeIntersection::Allowed(eff) => Ok(eff.filter().clone()),
        ScopeIntersection::Empty => Ok(caller_cap.filter().clone()),
    }
}

fn run_put_governance_guards(
    state: &AppState,
    parsed: &ParsedViewUri,
    target: &PutTargetState,
    input_uris: &[String],
    warnings: &mut Vec<ViewDiagnostic>,
) -> HandlerResult<()> {
    // Hard governance guard: forbid mirroring identical input datasets across @shared/* and @ws/*
    // within `gov_scope = caller_cap ∩ Layered(target_scope)` (never cross-project `ScopeFilter::All`).
    let active_peers = state
        .store
        .list_views(&target.gov_scope, false)
        .map_err(|e| Box::new(err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())))?;
    if let Some(mirror_diag) = check_cross_mount_mirror_conflict(
        &parsed.uri,
        &target.title,
        target.linked_ws.as_ref().map(|w| w.id.as_str()),
        input_uris,
        &active_peers,
    ) {
        return Err(Box::new(validation_err_resp(
            ViewValidationReport::from_issues(vec![mirror_diag]),
        )));
    }
    // Soft governance warning if another active view already monitors the same primary input
    check_duplicate_primary_input_warning(&parsed.uri, &input_uris[0], &active_peers, warnings);
    warnings.extend(lint_view_visual_quality(&target.spec));
    Ok(())
}

fn assemble_evaluated_view_put(
    parsed: &ParsedViewUri,
    target: PutTargetState,
    next_ver: i32,
    canonical_body: String,
    sources: Vec<ViewInputSource>,
    input_rev_checks: Vec<kernel_store::RevisionCheck>,
    warnings: Vec<ViewDiagnostic>,
    snap: ViewSnapshot,
) -> EvaluatedViewPut {
    let input_uris: Vec<String> = sources.iter().map(|s| s.asset_uri.clone()).collect();
    let linked_ws_id = target.linked_ws.as_ref().map(|w| w.id.clone());
    let linked_ws_slug = target.linked_ws.as_ref().map(|w| w.slug.clone());
    let commit_input = ViewPutCommitInput {
        existing: target.existing,
        resetting_inactive: target.resetting_inactive,
        expected_revision: target.expected_revision,
        uri: parsed.uri.clone(),
        title: target.title,
        description: target.description,
        spec: target.spec,
        next_ver,
        canonical_body,
        input_uris: input_uris.clone(),
        input_rev_checks,
        linked_ws_id: linked_ws_id.clone(),
        linked_ws_slug,
        target_scope: target.target_scope,
    };
    EvaluatedViewPut {
        commit_input,
        linked_ws_id,
        input_uris,
        sources,
        warnings,
        snap,
        gov_scope: target.gov_scope,
    }
}

async fn eval_and_prepare_view_put(
    state: &AppState,
    parsed: &ParsedViewUri,
    mut target: PutTargetState,
    owner_ws: Option<&Workstream>,
    bound_slug: Option<&str>,
    caller_cap: &CallerReadCap,
    mut warnings: Vec<ViewDiagnostic>,
) -> HandlerResult<EvaluatedViewPut> {
    let input_ws_slug = owner_ws
        .or(target.linked_ws.as_ref())
        .map(|w| w.slug.as_str())
        .or(bound_slug);
    let empty_overrides = BTreeMap::new();
    let (sources, input_rev_checks) = resolve_view_inputs_with_checks(
        state,
        &target.spec,
        &target.target_scope,
        Some(caller_cap),
        input_ws_slug,
        &empty_overrides,
    )
    .await
    .map_err(|rep| Box::new(validation_err_resp(rep)))?;
    canonicalize_view_spec_inputs(&mut target.spec, input_ws_slug)
        .map_err(|rep| Box::new(validation_err_resp(rep)))?;
    let existing_active = target.existing.as_ref().filter(|_| !target.resetting_inactive);
    let old_spec_for_ratchet = match existing_active {
        Some(e) => Some(
            load_canonicalized_old_view_spec(e, parsed.default_mount)
                .map_err(|rep| Box::new(validation_err_resp(rep)))?,
        ),
        None => None,
    };
    let next_ver = existing_active.map(|e| e.version + 1).unwrap_or(1);
    let canonical_body = serde_json::to_string_pretty(&target.spec).expect("serialize ViewSpec");
    let temp_rev = blake3::hash(canonical_body.as_bytes()).to_hex()[..16].to_string();
    let snap = compile_and_run_view(
        &parsed.uri,
        &target.title,
        &target.description,
        next_ver,
        &temp_rev,
        &target.spec,
        &sources,
        old_spec_for_ratchet.as_ref(),
    )
    .await
    .map_err(|rep| Box::new(validation_err_resp(rep)))?;
    if !snap.passed {
        return Err(Box::new(validation_err_resp(
            ViewValidationReport::from_issues(collect_assertion_put_failures(&snap)),
        )));
    }
    let input_uris: Vec<String> = sources.iter().map(|s| s.asset_uri.clone()).collect();
    run_put_governance_guards(state, parsed, &target, &input_uris, &mut warnings)?;
    Ok(assemble_evaluated_view_put(
        parsed,
        target,
        next_ver,
        canonical_body,
        sources,
        input_rev_checks,
        warnings,
        snap,
    ))
}

fn commit_evaluated_view_put(
    state: &AppState,
    req_ctx: &DaemonRequestContext,
    eval: EvaluatedViewPut,
) -> Response {
    let outcome = match commit_view_put(&state.store, req_ctx.actor("api"), eval.commit_input) {
        Ok(v) => v,
        Err(err) => return control_plane_err_resp(err),
    };
    // Recompute authoritative revision & fingerprint from the persisted recipe row so publish
    // responses and `last_run_status` match an immediate re-run (`P2-02`).
    let mut snap = eval.snap;
    snap.revision = outcome.saved.revision.clone();
    snap.fingerprint = compute_view_fingerprint(&outcome.saved.revision, &eval.sources);
    snap.updated_at = effective_view_updated_at(&state.store, &outcome.saved, &eval.gov_scope);
    if outcome.changed {
        let _ = state.store.update_recipe_run_status_local(
            &outcome.canonical_id,
            &outcome.saved.revision,
            &snap.generated_at,
            &format!("passed#{}", snap.fingerprint),
        );
        let _ = state.store.clear_session_unlinked_datasets(
            req_ctx.session_id(),
            req_ctx.cwd(),
            &eval.input_uris,
        );
        req_ctx.mark_persisted(state);
        state.emit(
            "view_updated",
            &outcome.canonical_id,
            eval.linked_ws_id,
            Some(outcome.saved.revision.clone()),
        );
    }
    Json(json!({
        "status": "ok",
        "changed": outcome.changed,
        "view": format_view_summary(&state.store, &outcome.saved, &eval.gov_scope),
        "warnings": eval.warnings,
        "snapshot": snap,
    }))
    .into_response()
}

pub(super) fn ensure_view_scope_within_caller_cap(
    state: &AppState,
    verb: &str,
    uri: &str,
    existing: Option<&RecipeRecord>,
    target_scope: &str,
    owner_ws: Option<&Workstream>,
    linked_ws: Option<&Workstream>,
    caller_cap: &CallerReadCap,
) -> HandlerResult<()> {
    if let Some(ex) = existing {
        caller_cap
            .ensure_entity_in_scope(&state.store, &format!("view ({verb})"), uri, &ex.scope_id)
            .map_err(|e| Box::new(control_plane_err_resp(e)))?;
    }
    caller_cap
        .ensure_entity_in_scope(
            &state.store,
            &format!("view target scope ({verb})"),
            uri,
            target_scope,
        )
        .map_err(|e| Box::new(control_plane_err_resp(e)))?;
    for ws in [owner_ws, linked_ws].into_iter().flatten() {
        caller_cap
            .ensure_entity_in_scope(
                &state.store,
                &format!("workstream ({verb})"),
                &ws.slug,
                &ws.scope_id,
            )
            .map_err(|e| Box::new(control_plane_err_resp(e)))?;
    }
    Ok(())
}

pub(super) async fn handle_put(
    state: &AppState,
    req_ctx: &DaemonRequestContext,
    cmd: &ViewPutCommand,
    ctx_ws: Option<&Workstream>,
    bound_slug: Option<&str>,
    caller_cap: &CallerReadCap,
) -> Response {
    let (parsed, spec, warnings) = match parse_and_apply_put_overrides(cmd, bound_slug) {
        Ok(v) => v,
        Err(resp) => return *resp,
    };
    let owner_ws = if parsed.namespace == "ws" {
        match state.store.get_workstream_by_id_or_slug(&parsed.owner_slug) {
            Ok(Some(w)) => Some(w),
            Ok(None) => {
                return err_resp(
                    StatusCode::NOT_FOUND,
                    format!("workstream not found: {}", parsed.owner_slug),
                )
            }
            Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
        }
    } else {
        None
    };

    // Serialize `view put` against concurrent `data put` / Data Plane commits so assertions
    // verified during publish always match the committed input dataset revisions.
    let _data_guard = state.data_put_lock.lock().await;
    let mut target_state = match resolve_put_target_state(
        state,
        cmd,
        &parsed,
        spec,
        owner_ws.as_ref(),
        ctx_ws,
        caller_cap,
    ) {
        Ok(t) => t,
        Err(resp) => return *resp,
    };
    target_state.gov_scope =
        match compute_view_governance_scope(&state.store, caller_cap, &target_state.target_scope) {
            Ok(s) => s,
            Err(resp) => return *resp,
        };
    target_state.expected_revision =
        match check_explicit_put_revision(cmd, target_state.existing.as_ref()) {
            Ok(rev) => rev,
            Err(resp) => return *resp,
        };
    let eval = match eval_and_prepare_view_put(
        state,
        &parsed,
        target_state,
        owner_ws.as_ref(),
        bound_slug,
        caller_cap,
        warnings,
    )
    .await
    {
        Ok(e) => e,
        Err(resp) => return *resp,
    };
    commit_evaluated_view_put(state, req_ctx, eval)
}
