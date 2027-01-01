use super::eval::{
    df_err, eval_base_coverage, eval_row_key_uniqueness, eval_single_assertion_with_schema,
};
use super::ratchet::{check_red_flip_ban, RedFlipBanCtx};
use super::kpi::compute_kpis;
use super::schema_validate::validate_block_bindings_against_schema;
use super::sql_security::{
    build_restricted_view_context_prepared, validate_strict_view_query_sql, PreparedViewSources,
};
use super::{
    compute_view_fingerprint, EvaluatedAssertion, QuerySnapshot, ViewInputSource, ViewSnapshot,
    MAX_VIEW_EVAL_ROWS, VIEW_SQL_TIMEOUT_MS,
};
use crate::arrow_cell_to_json;
use chrono::Utc;
use datafusion::arrow::datatypes::Schema;
use datafusion::arrow::record_batch::RecordBatch;
use datafusion::catalog::MemTable;
use datafusion::prelude::SessionContext;
use futures_util::StreamExt;
use kernel_core::view::{
    AssertionSeverity, QuerySpec, ViewBlock, ViewDiagnostic, ViewSpec, ViewValidationReport,
};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

fn simple_error_diag(
    code: &str,
    path: String,
    message: String,
    fix_hint: Option<String>,
    available_columns: Vec<String>,
) -> ViewDiagnostic {
    ViewDiagnostic {
        severity: "error".into(),
        code: code.into(),
        path,
        message,
        allowed: Vec::new(),
        available_columns,
        did_you_mean: None,
        fix_hint,
        example: None,
    }
}

async fn collect_query_into_context(
    ctx: &SessionContext,
    sql: &str,
    max_eval_rows: usize,
) -> Result<(Vec<String>, Vec<Map<String, Value>>), String> {
    tokio::task::yield_now().await;
    let df = ctx
        .sql_with_options(sql, crate::readonly_sql_options())
        .await
        .map_err(df_err)?;
    let arrow_schema = Arc::new(df.schema().as_arrow().clone());
    let columns: Vec<String> = arrow_schema.fields().iter().map(|f| f.name().clone()).collect();
    let mut stream = df.execute_stream().await.map_err(df_err)?;
    let mut batches = Vec::new();
    let mut rows = Vec::new();

    while let Some(batch_res) = stream.next().await {
        let batch: RecordBatch = batch_res.map_err(df_err)?;
        if rows.len() + batch.num_rows() > max_eval_rows {
            return Err(format!(
                "Query exceeded MAX_VIEW_EVAL_ROWS ({}) — pre-aggregate or filter data.",
                max_eval_rows
            ));
        }
        for r in 0..batch.num_rows() {
            let mut obj = Map::with_capacity(columns.len());
            for (c, col_name) in columns.iter().enumerate() {
                obj.insert(col_name.clone(), arrow_cell_to_json(batch.column(c), r));
            }
            rows.push(obj);
        }
        batches.push(batch);
    }

    let mem = MemTable::try_new(arrow_schema, vec![batches]).map_err(df_err)?;
    ctx.register_table("__result", Arc::new(mem)).map_err(df_err)?;
    Ok((columns, rows))
}

async fn compile_and_check_schemas(
    spec: &ViewSpec,
    prepared: &PreparedViewSources,
) -> Result<(), ViewValidationReport> {
    let mut issues = Vec::new();
    for (qname, qspec) in &spec.queries {
        if let Err(msg) = validate_strict_view_query_sql(&qspec.sql) {
            issues.push(simple_error_diag(
                "SQL_SECURITY_REJECTED",
                format!("$.queries.{}.sql", qname),
                msg,
                Some("Use a single read-only SELECT / WITH statement over declared `inputs` aliases.".into()),
                Vec::new(),
            ));
        }
    }
    if !issues.is_empty() {
        return Err(ViewValidationReport::from_issues(issues));
    }

    let base_ctx = build_restricted_view_context_prepared(prepared)
        .await
        .map_err(|e| {
            ViewValidationReport::from_issues(vec![simple_error_diag(
                "INPUT_BIND_FAILED",
                "$.inputs".into(),
                format!("Failed to mount declared inputs: {}", e),
                None,
                Vec::new(),
            )])
        })?;

    let mut schemas: BTreeMap<String, Arc<Schema>> = BTreeMap::new();
    for (qname, qspec) in &spec.queries {
        match base_ctx
            .sql_with_options(&qspec.sql, crate::readonly_sql_options())
            .await
        {
            Ok(df) => {
                schemas.insert(qname.clone(), Arc::new(df.schema().as_arrow().clone()));
            }
            Err(e) => {
                issues.push(simple_error_diag(
                    "SQL_COMPILE_ERROR",
                    format!("$.queries.{}.sql", qname),
                    format!("DataFusion failed to plan query '{}': {}", qname, e),
                    Some("Verify table aliases match `inputs` keys and all referenced columns exist.".into()),
                    Vec::new(),
                ));
            }
        }
    }
    validate_block_bindings_against_schema(spec, &schemas, &mut issues);
    if !issues.is_empty() {
        return Err(ViewValidationReport::from_issues(issues));
    }
    Ok(())
}

struct QueryEvalInput<'a> {
    spec: &'a ViewSpec,
    qname: &'a str,
    qspec: &'a QuerySpec,
    old_spec_for_ratchet: Option<&'a ViewSpec>,
}

fn find_bound_row_key<'a>(spec: &'a ViewSpec, qname: &str) -> Option<&'a [String]> {
    spec.blocks.iter().find_map(|b| match b {
        ViewBlock::DataTable { query, row_key, .. } if query == qname => Some(row_key.as_slice()),
        _ => None,
    })
}

async fn evaluate_base_coverage_for_query(
    qname: &str,
    bc: &kernel_core::view::BaseCoverageSpec,
    new_row_key: Option<&[String]>,
    qctx: &SessionContext,
    result_cols: &std::collections::BTreeSet<String>,
    full_rows: &[Map<String, Value>],
    max_eval_rows: usize,
    issues: &mut Vec<ViewDiagnostic>,
) -> Option<EvaluatedAssertion> {
    match new_row_key {
        Some(rk) => match eval_base_coverage(
            qctx,
            bc,
            rk,
            Some(result_cols),
            full_rows,
            max_eval_rows,
        )
        .await
        {
            Ok(chk) => Some(chk),
            Err(msg) => {
                issues.push(simple_error_diag(
                    "BASE_COVERAGE_INVALID",
                    format!("$.queries.{}.base_coverage", qname),
                    msg,
                    None,
                    Vec::new(),
                ));
                None
            }
        },
        None => {
            issues.push(simple_error_diag(
                "BASE_COVERAGE_MISSING_ROW_KEY",
                format!("$.queries.{}.base_coverage", qname),
                format!(
                    "Query '{}' declares `base_coverage` against '{}' but has no bound `data_table` block with `row_key`.",
                    qname, bc.input
                ),
                Some("Add a `data_table` block bound to this query with an explicit `row_key` so base coverage can be verified.".into()),
                Vec::new(),
            ));
            None
        }
    }
}

async fn evaluate_query_invariants_and_assertions(
    input: &QueryEvalInput<'_>,
    qctx: &SessionContext,
    columns: &[String],
    full_rows: &[Map<String, Value>],
    max_eval_rows: usize,
    issues: &mut Vec<ViewDiagnostic>,
) -> Vec<EvaluatedAssertion> {
    let QueryEvalInput { spec, qname, qspec, old_spec_for_ratchet } = *input;
    let result_cols: std::collections::BTreeSet<String> = columns.iter().cloned().collect();
    let mut evaluated = Vec::new();
    for block in &spec.blocks {
        if let ViewBlock::DataTable { id, query, row_key, .. } = block {
            if query == qname {
                evaluated.push(eval_row_key_uniqueness(id, row_key, Some(&result_cols), full_rows));
            }
        }
    }
    let new_row_key = find_bound_row_key(spec, qname);
    if let Some(ref bc) = qspec.base_coverage {
        if let Some(chk) = evaluate_base_coverage_for_query(
            qname, bc, new_row_key, qctx, &result_cols, full_rows, max_eval_rows, issues,
        )
        .await
        {
            evaluated.push(chk);
        }
    }
    for (aidx, aspec) in qspec.assertions.iter().enumerate() {
        match eval_single_assertion_with_schema(
            qctx,
            aspec,
            Some(&result_cols),
            full_rows,
            max_eval_rows,
        )
        .await
        {
            Ok(chk) => evaluated.push(chk),
            Err(msg) => issues.push(simple_error_diag(
                "ASSERTION_INVALID",
                format!("$.queries.{}.assertions[{}]", qname, aidx),
                msg,
                None,
                columns.to_vec(),
            )),
        }
    }
    if let Some(old_spec) = old_spec_for_ratchet {
        if let Some(old_q) = old_spec.queries.get(qname) {
            check_red_flip_ban(
                &RedFlipBanCtx {
                    qname,
                    old_q,
                    new_q: qspec,
                    old_inputs: &old_spec.inputs,
                    new_inputs: &spec.inputs,
                    old_row_key: find_bound_row_key(old_spec, qname),
                    new_row_key,
                    new_ctx: qctx,
                    new_result_cols: &result_cols,
                    new_rows: full_rows,
                    max_eval_rows,
                },
                issues,
            )
            .await;
        }
    }
    evaluated
}

fn finalize_query_snapshot(
    columns: Vec<String>,
    full_rows: &[Map<String, Value>],
    max_rows: usize,
    evaluated_assertions: Vec<EvaluatedAssertion>,
) -> QuerySnapshot {
    let error_failures = evaluated_assertions
        .iter()
        .filter(|a| !a.passed && a.severity == AssertionSeverity::Error)
        .count();
    let warn_failures = evaluated_assertions
        .iter()
        .filter(|a| !a.passed && a.severity == AssertionSeverity::Warn)
        .count();
    let total_rows = full_rows.len();
    let display_rows: Vec<Map<String, Value>> = full_rows.iter().take(max_rows).cloned().collect();
    let row_count = display_rows.len();
    QuerySnapshot {
        columns,
        rows: display_rows,
        total_rows,
        row_count,
        truncated: total_rows > row_count,
        assertions: evaluated_assertions,
        passed: error_failures == 0,
        error_failures,
        warn_failures,
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ViewExecLimits {
    pub timeout_ms: u64,
    pub max_eval_rows: usize,
}

#[derive(Debug, Clone, Copy)]
pub struct ViewRunMeta<'a> {
    pub uri: &'a str,
    pub fallback_title: &'a str,
    pub fallback_desc: &'a str,
    pub version: i32,
    pub revision: &'a str,
}

async fn run_view_query_with_deadline(
    qctx: &SessionContext,
    qname: &str,
    sql: &str,
    limits: ViewExecLimits,
    deadline: tokio::time::Instant,
    issues: &mut Vec<ViewDiagnostic>,
) -> Option<(Vec<String>, Vec<Map<String, Value>>)> {
    match tokio::time::timeout_at(
        deadline,
        collect_query_into_context(qctx, sql, limits.max_eval_rows),
    )
    .await
    {
        Err(_) => {
            issues.push(simple_error_diag(
                "SQL_TIMEOUT",
                format!("$.queries.{}.sql", qname),
                format!("Query '{}' timed out after {} ms.", qname, limits.timeout_ms),
                Some("Pre-aggregate large inputs in CTEs or filter rows earlier.".into()),
                Vec::new(),
            ));
            None
        }
        Ok(Err(msg)) => {
            let code = if msg.contains("MAX_VIEW_EVAL_ROWS") {
                "QUERY_ROW_CAP_EXCEEDED"
            } else {
                "SQL_RUNTIME_ERROR"
            };
            issues.push(simple_error_diag(
                code,
                format!("$.queries.{}.sql", qname),
                msg,
                Some("Aggregate rows or add filtering to stay within 50,000 evaluated rows.".into()),
                Vec::new(),
            ));
            None
        }
        Ok(Ok(pair)) => Some(pair),
    }
}

async fn execute_single_view_query(
    input: &QueryEvalInput<'_>,
    prepared: &PreparedViewSources,
    limits: ViewExecLimits,
    issues: &mut Vec<ViewDiagnostic>,
) -> Option<(QuerySnapshot, Vec<Map<String, Value>>)> {
    let QueryEvalInput { qname, qspec, .. } = *input;
    let qctx = match build_restricted_view_context_prepared(prepared).await {
        Ok(ctx) => ctx,
        Err(e) => {
            issues.push(simple_error_diag(
                "INPUT_BIND_FAILED",
                "$.inputs".into(),
                format!("Failed to mount declared inputs: {}", e),
                None,
                Vec::new(),
            ));
            return None;
        }
    };
    let deadline = tokio::time::Instant::now() + Duration::from_millis(limits.timeout_ms);
    let (columns, full_rows) =
        run_view_query_with_deadline(&qctx, qname, &qspec.sql, limits, deadline, issues).await?;

    let Ok(evaluated_assertions) = tokio::time::timeout_at(
        deadline,
        evaluate_query_invariants_and_assertions(
            input,
            &qctx,
            &columns,
            &full_rows,
            limits.max_eval_rows,
            issues,
        ),
    )
    .await
    else {
        issues.push(simple_error_diag(
            "SQL_TIMEOUT",
            format!("$.queries.{}.assertions", qname),
            format!("Query '{}' assertions timed out after {} ms.", qname, limits.timeout_ms),
            Some("Simplify assertion SQL or reduce evaluated rows.".into()),
            Vec::new(),
        ));
        return None;
    };

    let snapshot = finalize_query_snapshot(columns, &full_rows, qspec.max_rows, evaluated_assertions);
    Some((snapshot, full_rows))
}

fn check_deleted_queries_ratchet(
    spec: &ViewSpec,
    old_spec_for_ratchet: Option<&ViewSpec>,
    issues: &mut Vec<ViewDiagnostic>,
) {
    let Some(old_spec) = old_spec_for_ratchet else {
        return;
    };
    for (old_qname, old_q) in &old_spec.queries {
        let has_error_assertions = old_q
            .assertions
            .iter()
            .any(|a| a.severity == AssertionSeverity::Error);
        if !spec.queries.contains_key(old_qname)
            && (has_error_assertions || old_q.base_coverage.is_some())
        {
            issues.push(simple_error_diag(
                "ASSERTION_RATCHET_BLOCKED",
                "$.queries".into(),
                format!(
                    "Cannot delete query '{}' which holds active error-level assertions or `base_coverage` (Red-Flip Ban).",
                    old_qname
                ),
                Some("Keep query name intact so existing assertions and `base_coverage` continue to guard output.".into()),
                Vec::new(),
            ));
        }
    }
}

/// Compile, type-check, execute, and evaluate all queries, invariants, assertions, and KPIs for a `ViewSpec`.
pub async fn compile_and_run_view(
    uri: &str,
    fallback_title: &str,
    fallback_desc: &str,
    version: i32,
    revision: &str,
    spec: &ViewSpec,
    sources: &[ViewInputSource],
    old_spec_for_ratchet: Option<&ViewSpec>,
) -> Result<ViewSnapshot, ViewValidationReport> {
    compile_and_run_view_with_limits(
        &ViewRunMeta {
            uri,
            fallback_title,
            fallback_desc,
            version,
            revision,
        },
        spec,
        sources,
        old_spec_for_ratchet,
        ViewExecLimits {
            timeout_ms: VIEW_SQL_TIMEOUT_MS,
            max_eval_rows: MAX_VIEW_EVAL_ROWS,
        },
    )
    .await
}

pub async fn compile_and_run_view_with_limits(
    meta: &ViewRunMeta<'_>,
    spec: &ViewSpec,
    sources: &[ViewInputSource],
    old_spec_for_ratchet: Option<&ViewSpec>,
    limits: ViewExecLimits,
) -> Result<ViewSnapshot, ViewValidationReport> {
    let ViewRunMeta { uri, fallback_title, fallback_desc, version, revision } = *meta;
    let prepared = PreparedViewSources::prepare(sources).await.map_err(|e| {
        ViewValidationReport::from_issues(vec![simple_error_diag(
            "INPUT_BIND_FAILED",
            "$.inputs".into(),
            format!("Failed to prepare declared inputs: {}", e),
            None,
            Vec::new(),
        )])
    })?;
    compile_and_check_schemas(spec, &prepared).await?;

    let mut issues = Vec::new();
    let mut query_snapshots = BTreeMap::new();
    let mut all_rows_by_query = BTreeMap::new();
    for (qname, qspec) in &spec.queries {
        let eval_input = QueryEvalInput {
            spec,
            qname,
            qspec,
            old_spec_for_ratchet,
        };
        if let Some((qsnap, full_rows)) =
            execute_single_view_query(&eval_input, &prepared, limits, &mut issues).await
        {
            query_snapshots.insert(qname.clone(), qsnap);
            all_rows_by_query.insert(qname.clone(), full_rows);
        }
    }
    check_deleted_queries_ratchet(spec, old_spec_for_ratchet, &mut issues);
    if !issues.is_empty() {
        return Err(ViewValidationReport::from_issues(issues));
    }

    let mut block_kpis = BTreeMap::new();
    for block in &spec.blocks {
        if let ViewBlock::KpiStrip { id, query, items, .. } = block {
            block_kpis.insert(id.clone(), compute_kpis(items, &all_rows_by_query[query]));
        }
    }

    let total_err: usize = query_snapshots.values().map(|q| q.error_failures).sum();
    let total_warn: usize = query_snapshots.values().map(|q| q.warn_failures).sum();
    let input_versions = sources
        .iter()
        .map(|s| (s.alias.clone(), s.version.clone()))
        .collect();

    Ok(ViewSnapshot {
        uri: uri.to_string(),
        title: spec.title.clone().unwrap_or_else(|| fallback_title.to_string()),
        description: spec.description.clone().unwrap_or_else(|| fallback_desc.to_string()),
        version,
        revision: revision.to_string(),
        fingerprint: compute_view_fingerprint(revision, sources),
        passed: total_err == 0,
        error_failures: total_err,
        warn_failures: total_warn,
        input_versions,
        spec: spec.clone(),
        queries: query_snapshots,
        block_kpis,
        updated_at: String::new(),
        generated_at: Utc::now().to_rfc3339(),
    })
}
