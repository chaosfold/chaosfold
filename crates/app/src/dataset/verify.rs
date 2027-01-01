//! HTTP-free `verify_publication` (`run_recipe_assertions`) use case (`Wave 2D`).

use super::error::{DatasetConflict, DatasetConflictCode, DatasetError};
use super::ports::{DatasetRuntimePort, StagedTempFile};
use kernel_core::models::now_utc_rfc3339;
use kernel_core::ops::ActorRef;
use kernel_data::assertions::{run_assertion_suite, AssertionSuiteResult};
use kernel_data::{
    extract_external_sql_tables, materialize_sql_to_parquet, AnalyticalFormat,
    AnalyticalTableSource,
};
use kernel_store::dataset::{
    build_dataset_upsert_op, check_asset_precondition, BlobHash, CheckedVerification,
    DatasetCommand, DatasetView, PublicationId, WritePrecondition,
};
use kernel_store::{RevisionCheck, RevisionConflictError, RevisionTarget, Store};
use serde_json::{json, Value};

pub const DEFAULT_SQL_TIMEOUT_MS: u64 = 15_000;

#[derive(Debug)]
pub struct AssertionFailureAlert {
    pub entity_ref: String,
    pub title: String,
}

pub struct VerifyPublicationInput {
    pub target_table: Option<String>,
    pub sql: Option<String>,
    pub asset_id: Option<String>,
    pub recipe_uri: Option<String>,
    pub assets: Vec<String>,
    pub assertions: Value,
    pub max_cloud_files: Option<usize>,
    pub precondition: WritePrecondition,
}

pub struct VerifyPublicationOutcome {
    pub ok: bool,
    pub target_table: String,
    pub verification_status: String,
    pub assertions: AssertionSuiteResult,
    pub failure_alert: Option<AssertionFailureAlert>,
}

enum VerifyTarget {
    AdHoc,
    Bound(PreEvalTarget),
}

struct PreEvalTarget {
    asset_id: String,
    expected_revision: String,
    is_versioned_dataset: bool,
    evaluated_publication_id: Option<PublicationId>,
    evaluated_content_hash: Option<BlobHash>,
}

pub fn verification_status_from_assertions(suite: &AssertionSuiteResult) -> &'static str {
    if suite.failed_count > 0 {
        "failed"
    } else if suite.total > 0 {
        "verified"
    } else {
        "draft"
    }
}

async fn prepare_assertion_target(
    runtime: &dyn DatasetRuntimePort,
    req: &VerifyPublicationInput,
) -> Result<(String, Vec<AnalyticalTableSource>, Option<StagedTempFile>), DatasetError> {
    let target = req
        .target_table
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("")
        .to_string();

    if let Some(sql) = req.sql.as_deref().filter(|s| !s.trim().is_empty()) {
        let mut base = runtime
            .resolve_complete_sql_sources(sql, &req.assets, req.max_cloud_files)
            .await?;
        let mat = materialize_sql_to_parquet(&base, sql, 100_000, DEFAULT_SQL_TIMEOUT_MS)
            .await
            .map_err(DatasetError::bad_request)?;
        let staged_pq = runtime.stage_temp_parquet(
            &format!("assert-{}.parquet", &mat.blake3_hash[..16]),
            &mat.parquet_bytes,
        )?;
        let out_target = "crystallized_output".to_string();
        base.retain(|s| s.table_name != "crystallized_output");
        base.push(AnalyticalTableSource {
            table_name: out_target.clone(),
            asset_id: None,
            asset_uri: None,
            title: out_target.clone(),
            format: AnalyticalFormat::Parquet,
            location: staged_pq.path().to_string_lossy().to_string(),
            source_kind: "local_fs".into(),
            publication_id: None,
            content_hash: None,
            narrowed_subpath: false,
        });
        return Ok((out_target, base, Some(staged_pq)));
    }

    if target.is_empty() {
        return Err(DatasetError::BadRequest(
            "either target_table or sql is required for run_assertions".into(),
        ));
    }
    let sources = runtime
        .resolve_complete_sql_sources(
            &format!("SELECT * FROM {} LIMIT 1", target),
            &req.assets,
            req.max_cloud_files,
        )
        .await?;
    Ok((target, sources, None))
}

async fn append_rule_sql_sources(
    runtime: &dyn DatasetRuntimePort,
    req: &VerifyPublicationInput,
    sources: &mut Vec<AnalyticalTableSource>,
) -> Result<(), DatasetError> {
    let Some(arr) = req.assertions.as_array() else {
        return Ok(());
    };
    for r in arr {
        if let Some(rule_sql) = r.get("sql").and_then(|v| v.as_str()) {
            let extra = runtime
                .resolve_complete_sql_sources(rule_sql, &req.assets, req.max_cloud_files)
                .await?;
            for s in extra {
                if !sources.iter().any(|x| x.table_name == s.table_name) {
                    sources.push(s);
                }
            }
        }
    }
    Ok(())
}

fn persist_verification(
    store: &Store,
    actor: ActorRef,
    pre: PreEvalTarget,
    ver_status: &str,
    assertions: &AssertionSuiteResult,
) -> Result<Option<AssertionFailureAlert>, DatasetError> {
    let Some(ast) = store
        .get_asset_by_id(&pre.asset_id)
        .map_err(DatasetError::internal)?
    else {
        return Err(DatasetError::NotFound(format!(
            "asset '{}' disappeared during verification",
            pre.asset_id
        )));
    };
    if ast.revision != pre.expected_revision {
        let rc = RevisionConflictError {
            target: ast.id.clone(),
            expected: pre.expected_revision,
            actual: ast.revision,
        };
        return Err(DatasetError::conflict(DatasetConflict::from_revision_conflict(
            store, &rc,
        )));
    }
    let chk = RevisionCheck {
        target: RevisionTarget::Asset(ast.id.clone()),
        expected_revision: pre.expected_revision,
    };
    let op = build_dataset_upsert_op(
        Some(&ast),
        DatasetCommand::RecordVerification(CheckedVerification {
            target_publication_id: pre.evaluated_publication_id,
            expected_content_hash: pre.evaluated_content_hash,
            verification_status: ver_status.to_string(),
            assertions: json!(assertions),
        }),
        &now_utc_rfc3339(),
    )
    .map_err(DatasetError::bad_request)?;
    let outcome = store
        .commit_ops_checked_with_outcome(actor, Some(&ast.scope_id), vec![op], &chk)
        .map_err(|e| DatasetError::from_commit_error(store, e, None))?;
    let committed = outcome.asset_record(&ast.id);
    let entity_ref = committed
        .map(|a| a.id.clone())
        .or_else(|| outcome.canonical_asset_id(&ast.id).map(ToString::to_string))
        .unwrap_or(ast.id);
    let title = committed.map(|a| a.title.clone()).unwrap_or(ast.title);
    Ok((ver_status == "failed").then_some(AssertionFailureAlert { entity_ref, title }))
}

fn load_pre_eval_target(
    store: &Store,
    req: &VerifyPublicationInput,
) -> Result<VerifyTarget, DatasetError> {
    let Some(aid) = req
        .asset_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        if !matches!(req.precondition, WritePrecondition::Implicit) {
            return Err(DatasetError::bad_request(
                "expected_revision / If-Match is only supported when asset_id is provided",
            ));
        }
        return Ok(VerifyTarget::AdHoc);
    };
    let existing = store.get_asset(aid).map_err(DatasetError::internal)?;
    if let Err(mm) = check_asset_precondition(&req.precondition, existing.as_ref()) {
        let uri = existing
            .as_ref()
            .map(|a| a.uri.as_str())
            .unwrap_or(aid);
        return Err(DatasetError::conflict(DatasetConflict::from_store(
            store,
            uri,
            existing.as_ref(),
            DatasetConflictCode::for_asset(existing.as_ref()),
            format!(
                "revision conflict on '{}': expected '{}', actual '{}'",
                uri, mm.expected, mm.actual
            ),
            Some(mm.expected),
            Some(mm.actual),
        )));
    }
    let Some(a) = existing else {
        return Err(DatasetError::NotFound(format!(
            "asset not found: {}",
            aid
        )));
    };
    let view = DatasetView::from_asset(&a);
    Ok(VerifyTarget::Bound(PreEvalTarget {
        asset_id: a.id,
        expected_revision: a.revision,
        is_versioned_dataset: view.head().is_some(),
        evaluated_publication_id: None,
        evaluated_content_hash: None,
    }))
}

fn bind_evaluated_source_to_target(
    pre: &mut PreEvalTarget,
    req: &VerifyPublicationInput,
    target: &str,
    sources: &[AnalyticalTableSource],
) -> Result<(), DatasetError> {
    if req.sql.as_deref().is_some_and(|s| !s.trim().is_empty()) {
        return Err(DatasetError::BadRequest(
            "cannot persist assertion verification onto an asset_id when evaluating ad-hoc sql; evaluate the asset's target_table or use materialize".into(),
        ));
    }
    let Some(src) = sources
        .iter()
        .find(|s| s.table_name.eq_ignore_ascii_case(target))
    else {
        return Err(DatasetError::BadRequest(format!(
            "evaluated target_table '{}' was not resolved from asset '{}'",
            target, pre.asset_id
        )));
    };
    if src.asset_id.as_deref() != Some(pre.asset_id.as_str()) {
        return Err(DatasetError::BadRequest(format!(
            "evaluated target_table '{}' does not belong to asset '{}'",
            target, pre.asset_id
        )));
    }
    if src.narrowed_subpath {
        return Err(DatasetError::BadRequest(format!(
            "cannot persist asset-wide verification onto '{}' from a narrowed asset#subpath source '{}'; run standalone assertions without asset_id or verify the complete asset",
            pre.asset_id, target
        )));
    }
    if pre.is_versioned_dataset {
        let pid_raw = src.publication_id.as_deref().ok_or_else(|| {
            DatasetError::BadRequest(format!(
                "evaluated target_table '{}' is missing authoritative publication_id for versioned asset '{}'",
                target, pre.asset_id
            ))
        })?;
        let pid = PublicationId::new(pid_raw).ok_or_else(|| {
            DatasetError::BadRequest(format!(
                "invalid publication_id '{}' on evaluated target_table '{}'",
                pid_raw, target
            ))
        })?;
        let hash = match src.content_hash.as_deref() {
            Some(h) => Some(BlobHash::new(h).ok_or_else(|| {
                DatasetError::BadRequest(format!(
                    "invalid content_hash '{}' on evaluated target_table '{}'",
                    h, target
                ))
            })?),
            None => None,
        };
        pre.evaluated_publication_id = Some(pid);
        pre.evaluated_content_hash = hash;
    }
    Ok(())
}

/// Enforce that every certifying SQL assertion rule (`sql_scalar_assert`) evaluates ONLY the
/// bound `target_table` when persisting verification onto an asset/publication (`P1-01`).
pub(super) fn validate_certifying_sql_assertions(
    target: &str,
    assertions: &Value,
) -> Result<(), DatasetError> {
    let Some(arr) = assertions.as_array() else {
        return Ok(());
    };
    let target_lower = target.to_ascii_lowercase();
    for rule in arr {
        let Some(rule_sql) = rule.get("sql").and_then(|v| v.as_str()) else {
            continue;
        };
        let referenced = extract_external_sql_tables(rule_sql).map_err(DatasetError::bad_request)?;
        if referenced.is_empty()
            || !referenced.contains(&target_lower)
            || referenced.iter().any(|t| t != &target_lower)
        {
            return Err(DatasetError::BadRequest(format!(
                "certifying sql assertion must reference only target_table '{}' (found {:?}); omit asset_id for standalone cross-table assertions",
                target, referenced
            )));
        }
    }
    Ok(())
}

/// HTTP-free deterministic assertion verification use case.
pub async fn verify_publication(
    store: &Store,
    runtime: &dyn DatasetRuntimePort,
    actor: ActorRef,
    _scope_id: &str,
    req: &VerifyPublicationInput,
) -> Result<VerifyPublicationOutcome, DatasetError> {
    let mut verify_target = load_pre_eval_target(store, req)?;
    let (target, mut sources, _staged_guard) = prepare_assertion_target(runtime, req).await?;
    match &mut verify_target {
        VerifyTarget::Bound(pre) => {
            bind_evaluated_source_to_target(pre, req, &target, &sources)?;
            validate_certifying_sql_assertions(&target, &req.assertions)?;
            sources.retain(|s| s.table_name.eq_ignore_ascii_case(&target));
        }
        VerifyTarget::AdHoc => {
            append_rule_sql_sources(runtime, req, &mut sources).await?;
        }
    }

    let assertions = run_assertion_suite(&sources, &target, &req.assertions, DEFAULT_SQL_TIMEOUT_MS)
        .await
        .map_err(DatasetError::bad_request)?;
    let ver_status = verification_status_from_assertions(&assertions).to_string();

    let failure_alert = match verify_target {
        VerifyTarget::Bound(pre) => {
            persist_verification(store, actor, pre, &ver_status, &assertions)?
        }
        VerifyTarget::AdHoc if ver_status == "failed" => {
            let fallback_ref = req
                .recipe_uri
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or(&target)
                .to_string();
            Some(AssertionFailureAlert {
                entity_ref: fallback_ref,
                title: target.clone(),
            })
        }
        VerifyTarget::AdHoc => None,
    };

    Ok(VerifyPublicationOutcome {
        ok: ver_status != "failed",
        target_table: target,
        verification_status: ver_status,
        assertions,
        failure_alert,
    })
}
