use super::{RunAssertionsReport, RunAssertionsRequest};
use crate::data_handlers::DaemonDatasetRuntime;
use crate::dataset_errors::dataset_error_to_anyhow;
use crate::state::AppState;
use anyhow::Result;
use kernel_app::dataset::{verify_publication, DatasetError, VerifyPublicationInput};
use kernel_core::models::{new_ulid, now_utc_rfc3339};
use kernel_core::ops::ActorRef;
use kernel_data::assertions::AssertionSuiteResult;
use kernel_store::dataset::WritePrecondition;
use kernel_store::MonotonicOp;
use serde_json::json;

pub(super) fn record_assertion_failure_alert(
    state: &AppState,
    actor: ActorRef,
    scope_id: &str,
    entity_ref: &str,
    title: &str,
    suite: &AssertionSuiteResult,
) {
    let failed_details: Vec<String> = suite
        .checks
        .iter()
        .filter(|c| !c.passed)
        .map(|c| format!("[{}] {}", c.rule_type, c.detail))
        .collect();
    let op = MonotonicOp::TimelineAppend {
        id: format!("evt_{}", new_ulid()),
        timestamp: now_utc_rfc3339(),
        workstream_id: None,
        todo_id: None,
        kind: "assertion_failed".into(),
        summary: format!(
            "Data assertion failed on '{}': {}/{} check(s) failed",
            title, suite.failed_count, suite.total
        ),
        details: failed_details.join("\n"),
        files: Vec::new(),
        commit_sha: String::new(),
        metadata: json!({
            "entity_ref": entity_ref,
            "failed_count": suite.failed_count,
            "total": suite.total,
        }),
    };
    if state
        .store
        .append_monotonic_ops(actor, Some(scope_id), vec![op])
        .is_ok()
    {
        state.emit("assertion_failed", entity_ref, None, None);
    }
}

pub(crate) async fn run_recipe_assertions_app(
    state: &AppState,
    actor: ActorRef,
    scope_id: &str,
    read_cap: &kernel_app::common::CallerReadCap,
    req: &RunAssertionsRequest,
) -> std::result::Result<RunAssertionsReport, DatasetError> {
    if let Some(aid) = req.asset_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(asset) = state.store.get_asset(aid).map_err(DatasetError::internal)? {
            if !read_cap.matches(&asset.scope_id) {
                return Err(DatasetError::Forbidden(format!(
                    "asset '{}' owned by scope '{}' is outside requested scope",
                    asset.uri, asset.scope_id
                )));
            }
        }
    }
    if let Some(ruri) = req.recipe_uri.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(rcp) = state
            .store
            .get_recipe_by_id_or_uri(ruri)
            .map_err(DatasetError::internal)?
        {
            if !read_cap.matches(&rcp.scope_id) {
                return Err(DatasetError::Forbidden(format!(
                    "recipe '{}' owned by scope '{}' is outside requested scope",
                    rcp.uri, rcp.scope_id
                )));
            }
        }
    }
    let runtime = DaemonDatasetRuntime::with_read_cap(state, read_cap.clone());
    let input = VerifyPublicationInput {
        target_table: req.target_table.clone(),
        sql: req.sql.clone(),
        asset_id: req.asset_id.clone(),
        recipe_uri: req.recipe_uri.clone(),
        assets: req.assets.clone(),
        assertions: req.assertions.clone(),
        max_cloud_files: req.max_cloud_files,
        precondition: WritePrecondition::from_optional_revision(req.expected_revision.as_deref()),
    };
    let out = verify_publication(&state.store, &runtime, actor.clone(), scope_id, &input).await?;
    if let Some(alert) = out.failure_alert {
        record_assertion_failure_alert(
            state,
            actor,
            scope_id,
            &alert.entity_ref,
            &alert.title,
            &out.assertions,
        );
    }
    Ok(RunAssertionsReport {
        ok: out.ok,
        target_table: out.target_table,
        verification_status: out.verification_status,
        assertions: out.assertions,
    })
}

/// Run deterministic CPU assertions on any table or SQL output and update asset/recipe status.
pub async fn run_recipe_assertions(
    state: &AppState,
    actor: ActorRef,
    scope_id: &str,
    req: &RunAssertionsRequest,
) -> Result<RunAssertionsReport> {
    let facts = kernel_app::common::RequestFacts {
        header_scope: (!scope_id.trim().is_empty()).then(|| scope_id.to_string()),
        ..Default::default()
    };
    let cap = kernel_app::common::CallerScopeCap::derive(
        &state.store,
        &facts,
        kernel_app::common::ScopePreset::ScopedAction,
        None,
    )
    .map_err(|e| anyhow::anyhow!(e.to_string()))?;
    let eff_cap = cap
        .monotonic_mutation_read_cap(&state.store, true)
        .map_err(|e| anyhow::anyhow!(e.to_string()))?;
    run_recipe_assertions_app(state, actor, scope_id, &eff_cap, req)
        .await
        .map_err(dataset_error_to_anyhow)
}
