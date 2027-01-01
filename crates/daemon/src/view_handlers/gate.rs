use super::resolve::{eval_saved_view_spec, resolve_view_inputs};
use super::taxonomy::view_workstream_slug;
use crate::dataset_errors::dataset_error_to_response;
use crate::data_handlers::{
    is_artifact_locally_available, materialize_data_artifact_version, parse_data_uri,
};
use crate::state::AppState;
use axum::response::Response;
use kernel_app::dataset::{DatasetError, LocalViewRunStatusUpdate};
use kernel_core::models::{AssetRecord, RecipeRecord};
use kernel_core::scope::ScopeFilter;
use kernel_core::view::{
    validate_view_spec_str, AssertionSeverity, ViewDiagnostic, ViewMount, ViewSpec,
};
use kernel_data::view_engine::{
    check_dataset_schema_degradation, compile_and_run_view, ViewSnapshot,
};
use kernel_store::{compute_active_views_set_token, RevisionCheck, RevisionTarget};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};

pub struct InMemoryDatasetCandidate<'a> {
    pub base_uri: &'a str,
    pub scope_id: &'a str,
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
    pub local_status_updates: Vec<LocalViewRunStatusUpdate>,
    /// Pre-commit read-set CAS checks (`ActiveViewsSet` + every sibling dataset asset read during
    /// dependent view evaluation) so concurrent sibling updates or view edits between gate
    /// evaluation and SQLite `BEGIN IMMEDIATE` fail with `409 Conflict` instead of committing a
    /// Green->Red cross-table regression (`P1-04`).
    pub read_set_rev_checks: Vec<RevisionCheck>,
}

fn validate_schema_degradation_and_index<'a>(
    candidates: &'a [InMemoryDatasetCandidate<'a>],
) -> Result<BTreeMap<&'a str, &'a InMemoryDatasetCandidate<'a>>, DatasetError> {
    let mut candidate_map = BTreeMap::new();
    for cand in candidates {
        if let Some(prev) = cand.existing_asset {
            if let Some(deg_msg) = check_dataset_schema_degradation(&prev.schema, cand.schema_json)
            {
                return Err(DatasetError::UnprocessableJson(json!({
                    "ok": false,
                    "error": "schema_degradation_blocked",
                    "code": "DATASET_NUMERIC_DEGRADATION",
                    "uri": cand.base_uri,
                    "message": deg_msg,
                    "fix_hint": "Ensure numeric columns do not contain string placeholders ('N/A', 'TBD', currency symbols) before running `chaosfold data put`.",
                })));
            }
        }
        candidate_map.insert(cand.base_uri, cand);
    }
    Ok(candidate_map)
}

type SiblingResolutionCache = HashMap<(String, Option<String>), (bool, RevisionCheck)>;

/// Pure input-URI intersection check (`P2-04`): identifies which candidate dataset URIs a view
/// depends on WITHOUT performing any SQLite lookup or remote materialization I/O.
fn find_matched_candidate_uris(
    spec: &ViewSpec,
    view_ws_slug: Option<&str>,
    candidate_map: &BTreeMap<&str, &InMemoryDatasetCandidate<'_>>,
) -> Vec<String> {
    let mut matched_set: BTreeSet<String> = BTreeSet::new();
    for u in spec.inputs.values() {
        if let Ok(p) = parse_data_uri(u, view_ws_slug) {
            if p.version.is_none() && candidate_map.contains_key(p.base_uri.as_str()) {
                matched_set.insert(p.base_uri);
            }
        }
    }
    matched_set.into_iter().collect()
}

async fn resolve_cached_sibling_input(
    state: &AppState,
    base_uri: &str,
    version: Option<&str>,
    sibling_cache: &mut SiblingResolutionCache,
) -> Result<(bool, RevisionCheck), DatasetError> {
    let cache_key = (base_uri.to_string(), version.map(ToString::to_string));
    if let Some(cached) = sibling_cache.get(&cache_key) {
        return Ok(cached.clone());
    }
    let resolved = match state.store.get_asset(base_uri).map_err(DatasetError::internal)? {
        Some(ast) => {
            let chk = RevisionCheck {
                target: RevisionTarget::Asset(ast.id.clone()),
                expected_revision: ast.revision.clone(),
            };
            let is_loc = if is_artifact_locally_available(&state.store, &ast, version) {
                true
            } else if crate::data_plane::resolve_read_data_plane(&state.store).is_some() {
                let hyd_res = tokio::time::timeout(
                    std::time::Duration::from_millis(1500),
                    materialize_data_artifact_version(state, &ast, version),
                )
                .await;
                matches!(hyd_res, Ok(Ok(_)))
            } else {
                false
            };
            (is_loc, chk)
        }
        None => (
            false,
            RevisionCheck {
                target: RevisionTarget::Asset(base_uri.to_string()),
                expected_revision: String::new(),
            },
        ),
    };
    sibling_cache.insert(cache_key, resolved.clone());
    Ok(resolved)
}

async fn check_view_siblings_for_dependent_view(
    state: &AppState,
    spec: &ViewSpec,
    view_ws_slug: Option<&str>,
    candidate_map: &BTreeMap<&str, &InMemoryDatasetCandidate<'_>>,
    sibling_cache: &mut SiblingResolutionCache,
) -> Result<(bool, Vec<RevisionCheck>), DatasetError> {
    let mut siblings_local = true;
    let mut sibling_checks: Vec<RevisionCheck> = Vec::new();
    for u in spec.inputs.values() {
        let Ok(p) = parse_data_uri(u, view_ws_slug) else {
            siblings_local = false;
            continue;
        };
        if p.version.is_none() && candidate_map.contains_key(p.base_uri.as_str()) {
            continue;
        }
        let (is_loc, chk) = resolve_cached_sibling_input(
            state,
            &p.base_uri,
            p.version.as_deref(),
            sibling_cache,
        )
        .await?;
        sibling_checks.push(chk);
        if !is_loc {
            siblings_local = false;
        }
    }
    Ok((siblings_local, sibling_checks))
}

async fn collect_prev_passing_assertions(
    state: &AppState,
    view: &RecipeRecord,
    spec: &ViewSpec,
    matched_uris: &[String],
    candidate_map: &BTreeMap<&str, &InMemoryDatasetCandidate<'_>>,
) -> (BTreeSet<(String, String)>, bool) {
    let mut prev_passing_ids = BTreeSet::new();
    let mut had_prev_baseline = false;
    let all_matched_existed = matched_uris
        .iter()
        .all(|mu| candidate_map[mu.as_str()].existing_asset.is_some());
    if all_matched_existed {
        if let Ok(old_snap) = eval_saved_view_spec(state, view, spec, None).await {
            had_prev_baseline = true;
            for (qname, q) in &old_snap.queries {
                for a in &q.assertions {
                    if a.severity == AssertionSeverity::Error && a.passed {
                        prev_passing_ids.insert((qname.clone(), a.id.clone()));
                    }
                }
            }
        }
    }
    (prev_passing_ids, had_prev_baseline)
}

fn check_view_assertion_regressions(
    view: &RecipeRecord,
    spec: &ViewSpec,
    new_snap: &ViewSnapshot,
    matched_uris: &[String],
    had_prev_baseline: bool,
    prev_passing_ids: &BTreeSet<(String, String)>,
) -> Result<(), DatasetError> {
    let mut regressed = Vec::new();
    for (qname, qsnap) in &new_snap.queries {
        for a in &qsnap.assertions {
            if a.severity != AssertionSeverity::Error || a.passed {
                continue;
            }
            let is_derived_invariant =
                a.rule_type == "row_key_unique" || a.rule_type == "base_coverage";
            let was_prev_passing = prev_passing_ids.contains(&(qname.clone(), a.id.clone()));
            if is_derived_invariant || !had_prev_baseline || was_prev_passing {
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
        let matched_label = matched_uris.join(", ");
        let batch_tip = if matched_uris.len() < spec.inputs.len() {
            " If this view checks cross-table invariants across multiple datasets, update them atomically with `chaosfold data put-batch`."
        } else {
            ""
        };
        return Err(DatasetError::UnprocessableJson(json!({
            "ok": false,
            "error": "linked_view_broken",
            "code": "LINKED_VIEW_ASSERTION_REGRESSION",
            "broken_view": view.uri,
            "failed_assertions": regressed,
            "fix_hint": format!(
                "Incoming rows for '{}' violated active assertions on '{}'. Fix the data defect (e.g. duplicate PKs, missing base rows, or inconsistent values) before saving.{}",
                matched_label, view.uri, batch_tip
            ),
        })));
    }
    Ok(())
}

fn record_linked_view_entry(
    outcome: &mut PreCommitViewGateOutcome,
    matched_uris: &[String],
    entry: Value,
) {
    for mu in matched_uris {
        outcome
            .per_dataset_linked_views
            .entry(mu.clone())
            .or_default()
            .push(entry.clone());
    }
    outcome.linked_views.push(entry);
}

fn linked_view_broken_err(
    uri: &str,
    diagnostics: Vec<ViewDiagnostic>,
    fix_hint: impl Into<String>,
) -> DatasetError {
    DatasetError::UnprocessableJson(json!({
        "ok": false,
        "error": "linked_view_broken",
        "code": "LINKED_VIEW_BROKEN",
        "broken_view": uri,
        "diagnostics": diagnostics,
        "fix_hint": fix_hint.into(),
    }))
}

async fn compile_view_under_candidates(
    state: &AppState,
    view: &RecipeRecord,
    spec: &ViewSpec,
    view_ws_slug: Option<&str>,
    matched_uris: &[String],
    candidate_map: &BTreeMap<&str, &InMemoryDatasetCandidate<'_>>,
) -> Result<ViewSnapshot, DatasetError> {
    let new_sources = resolve_view_inputs(
        state,
        spec,
        &view.scope_id,
        None,
        view_ws_slug,
        candidate_map,
    )
    .await
            .map_err(|rep| {
                linked_view_broken_err(
                    &view.uri,
                    rep.diagnostics,
                    "Active view failed input resolution. Evolve via Expand -> `chaosfold view put` -> Contract.",
                )
            })?;

    let matched_label = matched_uris.join(", ");
    compile_and_run_view(
        &view.uri,
        &view.title,
        &view.description,
        view.version,
        &view.revision,
        spec,
        &new_sources,
        None,
    )
    .await
    .map_err(|rep| {
        linked_view_broken_err(
            &view.uri,
            rep.diagnostics,
            format!(
                "Saving '{}' would break active view '{}'. Use Expand-and-Contract: keep existing columns first, update the view via `chaosfold view put {}`, then drop old columns.",
                matched_label, view.uri, view.uri
            ),
        )
    })
}

fn parse_dependent_view_spec(
    view: &RecipeRecord,
    view_ws_slug: Option<&str>,
    candidate_map: &BTreeMap<&str, &InMemoryDatasetCandidate<'_>>,
) -> Result<Option<ViewSpec>, DatasetError> {
    let default_mount = if view.uri.starts_with("view://ws/") {
        ViewMount::Ws
    } else {
        ViewMount::Nav
    };
    match validate_view_spec_str(&view.body, default_mount) {
        Ok((spec, _)) => Ok(Some(spec)),
        Err(rep) => {
            let mentions_candidate = view.input_assets.iter().any(|u| {
                parse_data_uri(u, view_ws_slug).ok().is_some_and(|p| {
                    p.version.is_none() && candidate_map.contains_key(p.base_uri.as_str())
                })
            }) || candidate_map.keys().any(|uri| view.body.contains(uri));
            if mentions_candidate {
                return Err(linked_view_broken_err(
                    &view.uri,
                    rep.diagnostics,
                    format!(
                        "Stored view '{}' has an invalid specification and could not be verified. Repair it with `chaosfold view put {}`.",
                        view.uri, view.uri
                    ),
                ));
            }
            Ok(None)
        }
    }
}

async fn evaluate_view_under_candidates(
    state: &AppState,
    view: &RecipeRecord,
    candidate_map: &BTreeMap<&str, &InMemoryDatasetCandidate<'_>>,
    sibling_cache: &mut SiblingResolutionCache,
    outcome: &mut PreCommitViewGateOutcome,
) -> Result<(), DatasetError> {
    let view_ws_slug = view_workstream_slug(view);
    let Some(spec) = parse_dependent_view_spec(view, view_ws_slug, candidate_map)? else {
        return Ok(());
    };
    let matched_uris = find_matched_candidate_uris(&spec, view_ws_slug, candidate_map);
    if matched_uris.is_empty() {
        return Ok(());
    }
    let (siblings_local, sibling_checks) = check_view_siblings_for_dependent_view(
        state,
        &spec,
        view_ws_slug,
        candidate_map,
        sibling_cache,
    )
    .await?;
    outcome.read_set_rev_checks.extend(sibling_checks);
    if !siblings_local {
        record_linked_view_entry(
            outcome,
            &matched_uris,
            json!({ "uri": view.uri, "status": "pending_hydration" }),
        );
        return Ok(());
    }

    let (prev_passing_ids, had_prev_baseline) =
        collect_prev_passing_assertions(state, view, &spec, &matched_uris, candidate_map).await;
    let new_snap =
        compile_view_under_candidates(state, view, &spec, view_ws_slug, &matched_uris, candidate_map)
            .await?;

    check_view_assertion_regressions(
        view,
        &spec,
        &new_snap,
        &matched_uris,
        had_prev_baseline,
        &prev_passing_ids,
    )?;

    let st_label = if new_snap.passed { "passed" } else { "failed" };
    let token = format!("{}#{}", st_label, new_snap.fingerprint);
    outcome.local_status_updates.push(LocalViewRunStatusUpdate {
        view_id: view.id.clone(),
        expected_revision: view.revision.clone(),
        generated_at: new_snap.generated_at,
        status_token: token,
    });
    record_linked_view_entry(
        outcome,
        &matched_uris,
        json!({
            "uri": view.uri,
            "status": st_label,
            "error_failures": new_snap.error_failures,
            "warn_failures": new_snap.warn_failures,
            "fingerprint": new_snap.fingerprint,
        }),
    );
    Ok(())
}

pub(crate) async fn pre_commit_data_put_batch_gate_err(
    state: &AppState,
    candidates: &[InMemoryDatasetCandidate<'_>],
) -> Result<PreCommitViewGateOutcome, DatasetError> {
    let candidate_map = validate_schema_degradation_and_index(candidates)?;
    let mut outcome = PreCommitViewGateOutcome::default();
    let active_views = state.store.list_views(&ScopeFilter::All, false).map_err(|err| {
        DatasetError::InternalJson(json!({
            "ok": false,
            "error": "view_gate_unavailable",
            "code": "VIEW_GATE_LIST_FAILED",
            "message": format!(
                "Failed to enumerate active views for pre-commit gate: {}",
                err
            ),
        }))
    })?;
    let active_view_pairs: Vec<(&str, &str)> = active_views
        .iter()
        .map(|v| (v.id.as_str(), v.revision.as_str()))
        .collect();
    outcome.read_set_rev_checks.push(RevisionCheck {
        target: RevisionTarget::ActiveViewsSet,
        expected_revision: compute_active_views_set_token(&active_view_pairs),
    });
    let mut sibling_cache = SiblingResolutionCache::new();
    for view in &active_views {
        evaluate_view_under_candidates(state, view, &candidate_map, &mut sibling_cache, &mut outcome)
            .await?;
    }
    Ok(outcome)
}

/// Pre-commit Objective Function Gate invoked synchronously inside `chaosfold data put` / `chaosfold data put-batch`
/// BEFORE writing blobs/OpLog:
/// 1. Blocks silent `Numeric -> Utf8` column degradation across dataset versions (`422`).
/// 2. Overlays all candidate datasets in-memory simultaneously and evaluates every active dependent view
///    whose sibling inputs are cached locally, blocking schema breakage and Green -> Red regressions (`422`).
pub async fn pre_commit_data_put_batch_gate(
    state: &AppState,
    candidates: &[InMemoryDatasetCandidate<'_>],
) -> std::result::Result<PreCommitViewGateOutcome, Box<Response>> {
    pre_commit_data_put_batch_gate_err(state, candidates)
        .await
        .map_err(|e| Box::new(dataset_error_to_response(e)))
}
