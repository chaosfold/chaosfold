use super::sql_security::validate_strict_view_query_sql;
use super::{EvaluatedAssertion, MAX_VIEW_EVAL_ROWS};
use crate::arrow_cell_to_json;
use chrono::{DateTime, Utc};
use datafusion::execution::SendableRecordBatchStream;
use datafusion::prelude::SessionContext;
use futures_util::StreamExt;
use kernel_core::view::{
    AssertionSeverity, BaseCoverageSpec, ViewAssertionRule, ViewAssertionSpec,
};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn df_err(e: datafusion::error::DataFusionError) -> String {
    e.to_string()
}

fn quote_sql_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

async fn open_projected_target_stream(
    ctx: &SessionContext,
    target: &str,
    cols: &[&str],
    missing_col_err: impl Fn(&str) -> String,
) -> Result<(BTreeMap<String, usize>, SendableRecordBatchStream), String> {
    let table_df = ctx.table(target).await.map_err(df_err)?;
    let sch = table_df.schema().as_arrow().clone();
    let mut unique_cols = Vec::new();
    let mut col_idx = BTreeMap::new();
    for &c in cols {
        if sch.field_with_name(c).is_err() {
            return Err(missing_col_err(c));
        }
        if !col_idx.contains_key(c) {
            col_idx.insert(c.to_string(), unique_cols.len());
            unique_cols.push(c);
        }
    }
    let proj = unique_cols
        .iter()
        .map(|c| quote_sql_ident(c))
        .collect::<Vec<_>>()
        .join(", ");
    let sql = format!("SELECT {} FROM {}", proj, quote_sql_ident(target));
    let df = ctx
        .sql_with_options(&sql, crate::readonly_sql_options())
        .await
        .map_err(df_err)?;
    let stream = df.execute_stream().await.map_err(df_err)?;
    Ok((col_idx, stream))
}

fn format_key_tuple(row: &Map<String, Value>, cols: &[String]) -> Option<String> {
    let mut parts = Vec::with_capacity(cols.len());
    for c in cols {
        match row.get(c) {
            None | Some(Value::Null) => return None,
            Some(v) => parts.push(v),
        }
    }
    Some(serde_json::to_string(&parts).expect("serialize key tuple"))
}

fn require_result_column(
    result_cols: Option<&BTreeSet<String>>,
    result_rows: &[Map<String, Value>],
    column: &str,
    err_msg: String,
) -> Result<(), String> {
    if let Some(cols) = result_cols {
        if !cols.contains(column) {
            return Err(err_msg);
        }
    } else if let Some(first) = result_rows.first() {
        if !first.contains_key(column) {
            return Err(err_msg);
        }
    }
    Ok(())
}

pub(super) fn eval_row_key_uniqueness(
    block_id: &str,
    row_key: &[String],
    result_cols: Option<&BTreeSet<String>>,
    rows: &[Map<String, Value>],
) -> EvaluatedAssertion {
    let missing_cols: Vec<String> = result_cols
        .map(|cols| {
            row_key
                .iter()
                .filter(|c| !cols.contains(c.as_str()))
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    if !missing_cols.is_empty() {
        return EvaluatedAssertion {
            id: format!("auto_row_key_{}", block_id),
            label: None,
            description: None,
            severity: AssertionSeverity::Error,
            target: "__result".into(),
            rule_type: "row_key_unique".into(),
            passed: false,
            detail: format!(
                "row_key ({}) missing column(s) from query schema: {:?}",
                row_key.join(", "),
                missing_cols
            ),
            observed: json!({ "missing_columns": missing_cols }),
        };
    }
    let mut seen = BTreeSet::new();
    let mut dup_examples = Vec::new();
    let mut null_count = 0usize;
    for r in rows {
        match format_key_tuple(r, row_key) {
            None => null_count += 1,
            Some(k) => {
                if !seen.insert(k.clone()) && dup_examples.len() < 5 {
                    dup_examples.push(k);
                }
            }
        }
    }
    let passed = null_count == 0 && dup_examples.is_empty();
    let detail = if passed {
        format!("row_key ({}) unique across {} row(s)", row_key.join(", "), rows.len())
    } else {
        format!(
            "row_key ({}) violation: {} null key(s), duplicate key sample={:?}",
            row_key.join(", "),
            null_count,
            dup_examples
        )
    };
    EvaluatedAssertion {
        id: format!("auto_row_key_{}", block_id),
        label: None,
        description: None,
        severity: AssertionSeverity::Error,
        target: "__result".into(),
        rule_type: "row_key_unique".into(),
        passed,
        detail,
        observed: json!({ "null_keys": null_count, "duplicate_sample": dup_examples }),
    }
}

fn format_key_tuple_from_batch(
    batch: &datafusion::arrow::record_batch::RecordBatch,
    row_idx: usize,
    key_col_indices: &[usize],
) -> Option<String> {
    let mut parts = Vec::with_capacity(key_col_indices.len());
    for &ci in key_col_indices {
        match arrow_cell_to_json(batch.column(ci), row_idx) {
            Value::Null => return None,
            v => parts.push(v),
        }
    }
    Some(serde_json::to_string(&parts).expect("serialize key tuple"))
}

async fn collect_base_coverage_keys(
    ctx: &SessionContext,
    bc: &BaseCoverageSpec,
    row_key: &[String],
    max_eval_rows: usize,
) -> Result<BTreeSet<String>, String> {
    let rk_set: BTreeSet<&str> = row_key.iter().map(String::as_str).collect();
    let mut req_cols: Vec<&str> = row_key.iter().map(String::as_str).collect();
    req_cols.extend(bc.where_eq.keys().map(String::as_str));
    let (col_idx, mut stream) = open_projected_target_stream(ctx, &bc.input, &req_cols, |c| {
        if rk_set.contains(c) {
            format!("`base_coverage.input` '{}' does not contain row_key column '{}'.", bc.input, c)
        } else {
            format!("`base_coverage.where_eq` column '{}' does not exist on input '{}'.", c, bc.input)
        }
    })
    .await?;
    let rk_indices: Vec<usize> = row_key.iter().map(|c| col_idx[c]).collect();
    let filter_checks: Vec<(usize, &Value)> = bc
        .where_eq
        .iter()
        .map(|(k, expected)| (col_idx[k], expected))
        .collect();

    let mut base_keys = BTreeSet::new();
    while let Some(batch_res) = stream.next().await {
        let batch = batch_res.map_err(df_err)?;
        for r in 0..batch.num_rows() {
            let matches_filter = filter_checks
                .iter()
                .all(|&(ci, expected)| arrow_cell_to_json(batch.column(ci), r) == *expected);
            if matches_filter {
                if let Some(kt) = format_key_tuple_from_batch(&batch, r, &rk_indices) {
                    base_keys.insert(kt);
                    if base_keys.len() > max_eval_rows {
                        return Err(format!(
                            "`base_coverage` input '{}' exceeded MAX_VIEW_EVAL_ROWS ({}) matched keys.",
                            bc.input, max_eval_rows
                        ));
                    }
                }
            }
        }
    }
    Ok(base_keys)
}

pub(super) async fn eval_base_coverage(
    ctx: &SessionContext,
    bc: &BaseCoverageSpec,
    row_key: &[String],
    result_cols: Option<&BTreeSet<String>>,
    result_rows: &[Map<String, Value>],
    max_eval_rows: usize,
) -> Result<EvaluatedAssertion, String> {
    for c in row_key {
        require_result_column(
            result_cols,
            result_rows,
            c,
            format!("`row_key` column '{}' does not exist on query result schema.", c),
        )?;
    }
    let base_keys = collect_base_coverage_keys(ctx, bc, row_key, max_eval_rows).await?;
    let mut res_keys = BTreeSet::new();
    for r in result_rows {
        if let Some(kt) = format_key_tuple(r, row_key) {
            res_keys.insert(kt);
        }
    }
    let missing: Vec<String> = base_keys.difference(&res_keys).take(10).cloned().collect();
    let extra: Vec<String> = res_keys.difference(&base_keys).take(10).cloned().collect();
    let passed = missing.is_empty() && extra.is_empty();
    let detail = if passed {
        format!("base_coverage matched all {} key(s) from '{}'", base_keys.len(), bc.input)
    } else {
        format!("base_coverage mismatch vs '{}': missing={:?}, extra={:?}", bc.input, missing, extra)
    };
    Ok(EvaluatedAssertion {
        id: format!("auto_base_coverage_{}", bc.input),
        label: None,
        description: None,
        severity: AssertionSeverity::Error,
        target: "__result".into(),
        rule_type: "base_coverage".into(),
        passed,
        detail,
        observed: json!({ "missing": missing, "extra": extra, "expected_count": base_keys.len() }),
    })
}

pub(super) fn value_as_f64(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64().filter(|f| f.is_finite()),
        Value::String(s) => s.trim().parse::<f64>().ok().filter(|f| f.is_finite()),
        _ => None,
    }
}

async fn eval_view_min_rows(
    ctx: &SessionContext,
    aspec: &ViewAssertionSpec,
    value: usize,
    result_rows: &[Map<String, Value>],
) -> Result<EvaluatedAssertion, String> {
    let cnt = if aspec.target == "__result" {
        result_rows.len()
    } else {
        let sql = format!("SELECT COUNT(*) FROM {}", quote_sql_ident(&aspec.target));
        let df = ctx
            .sql_with_options(&sql, crate::readonly_sql_options())
            .await
            .map_err(df_err)?;
        let mut stream = df.execute_stream().await.map_err(df_err)?;
        let mut count = 0usize;
        while let Some(batch_res) = stream.next().await {
            let batch = batch_res.map_err(df_err)?;
            if batch.num_rows() > 0 {
                count = arrow_cell_to_json(batch.column(0), 0)
                    .as_u64()
                    .unwrap_or(0) as usize;
            }
        }
        count
    };
    Ok(build_eval_result(
        aspec,
        "min_rows",
        cnt >= value,
        format!("row_count={} (required >= {})", cnt, value),
        json!(cnt),
    ))
}

fn build_eval_result(
    aspec: &ViewAssertionSpec,
    rule_type: &str,
    passed: bool,
    detail: String,
    observed: Value,
) -> EvaluatedAssertion {
    EvaluatedAssertion {
        id: aspec.id.clone(),
        label: aspec.label.clone(),
        description: aspec.description.clone(),
        severity: aspec.severity,
        target: aspec.target.clone(),
        rule_type: rule_type.into(),
        passed,
        detail,
        observed,
    }
}

async fn eval_view_max_null_ratio(
    ctx: &SessionContext,
    aspec: &ViewAssertionSpec,
    column: &str,
    max_ratio: f64,
    result_cols: Option<&BTreeSet<String>>,
    result_rows: &[Map<String, Value>],
) -> Result<EvaluatedAssertion, String> {
    let (total, nulls) = if aspec.target == "__result" {
        require_result_column(
            result_cols,
            result_rows,
            column,
            format!(
                "Assertion column '{}' does not exist on target '{}'.",
                column, aspec.target
            ),
        )?;
        let n = result_rows
            .iter()
            .filter(|r| matches!(r.get(column), None | Some(Value::Null)))
            .count();
        (result_rows.len(), n)
    } else {
        let (_, mut stream) = open_projected_target_stream(ctx, &aspec.target, &[column], |c| {
            format!("Assertion column '{}' does not exist on target '{}'.", c, aspec.target)
        })
        .await?;
        let mut total = 0usize;
        let mut nulls = 0usize;
        while let Some(batch_res) = stream.next().await {
            let batch = batch_res.map_err(df_err)?;
            total += batch.num_rows();
            for r in 0..batch.num_rows() {
                if matches!(arrow_cell_to_json(batch.column(0), r), Value::Null) {
                    nulls += 1;
                }
            }
        }
        (total, nulls)
    };
    let ratio = if total == 0 { 0.0 } else { nulls as f64 / total as f64 };
    Ok(build_eval_result(
        aspec,
        "max_null_ratio",
        ratio <= max_ratio,
        format!("column '{}' null_or_nonfinite_ratio={:.4} (max={:.4})", column, ratio, max_ratio),
        json!(ratio),
    ))
}

async fn eval_view_unique_keys(
    ctx: &SessionContext,
    aspec: &ViewAssertionSpec,
    columns: &[String],
    result_cols: Option<&BTreeSet<String>>,
    result_rows: &[Map<String, Value>],
    max_eval_rows: usize,
) -> Result<EvaluatedAssertion, String> {
    let mut seen = BTreeSet::new();
    let mut dups = 0usize;
    if aspec.target == "__result" {
        for c in columns {
            require_result_column(
                result_cols,
                result_rows,
                c,
                format!(
                    "Unique key column '{}' does not exist on target '{}'.",
                    c, aspec.target
                ),
            )?;
        }
        for r in result_rows {
            match format_key_tuple(r, columns) {
                None => dups += 1,
                Some(k) => {
                    if !seen.insert(k) {
                        dups += 1;
                    }
                }
            }
        }
    } else {
        let req_cols: Vec<&str> = columns.iter().map(String::as_str).collect();
        let (col_idx, mut stream) =
            open_projected_target_stream(ctx, &aspec.target, &req_cols, |c| {
                format!("Unique key column '{}' does not exist on target '{}'.", c, aspec.target)
            })
            .await?;
        let key_indices: Vec<usize> = columns.iter().map(|c| col_idx[c]).collect();
        while let Some(batch_res) = stream.next().await {
            let batch = batch_res.map_err(df_err)?;
            for r in 0..batch.num_rows() {
                match format_key_tuple_from_batch(&batch, r, &key_indices) {
                    None => dups += 1,
                    Some(k) => {
                        if !seen.insert(k) {
                            dups += 1;
                        } else if seen.len() > max_eval_rows {
                            return Err(format!(
                                "Assertion '{}' on target '{}' exceeded MAX_VIEW_EVAL_ROWS ({}) unique keys.",
                                aspec.id, aspec.target, max_eval_rows
                            ));
                        }
                    }
                }
            }
        }
    }
    Ok(build_eval_result(
        aspec,
        "unique_keys",
        dups == 0,
        format!("keys ({}) violations={}", columns.join(", "), dups),
        json!(dups),
    ))
}

async fn eval_view_sql_scalar(
    ctx: &SessionContext,
    aspec: &ViewAssertionSpec,
    sql: &str,
    op: &str,
    expected: &Value,
) -> Result<EvaluatedAssertion, String> {
    validate_strict_view_query_sql(sql)?;
    let df = ctx
        .sql_with_options(sql, crate::readonly_sql_options())
        .await
        .map_err(df_err)?;
    let num_cols = df.schema().fields().len();
    let mut stream = df
        .limit(0, Some(2))
        .map_err(df_err)?
        .execute_stream()
        .await
        .map_err(df_err)?;
    let mut total_rows = 0usize;
    let mut first_cell: Option<Value> = None;
    while let Some(batch_res) = stream.next().await {
        let batch = batch_res.map_err(df_err)?;
        if first_cell.is_none() && batch.num_rows() > 0 && num_cols > 0 {
            first_cell = Some(arrow_cell_to_json(batch.column(0), 0));
        }
        total_rows += batch.num_rows();
        if total_rows > 1 {
            break;
        }
    }
    if total_rows != 1 || num_cols != 1 {
        let truncated = total_rows > 1;
        let row_desc = if truncated {
            format!("at least {} row(s)", total_rows)
        } else {
            format!("{} row(s)", total_rows)
        };
        return Ok(build_eval_result(
            aspec,
            "sql_scalar_assert",
            false,
            format!(
                "scalar query must return exactly 1 row and 1 column (got {}, {} column(s))",
                row_desc, num_cols
            ),
            json!({ "rows": total_rows, "rows_truncated": truncated, "columns": num_cols }),
        ));
    }
    let obs_opt = first_cell.filter(crate::assertions::value_is_valid_numeric);
    Ok(match obs_opt {
        Some(obs) => {
            let passed = crate::assertions::compare_scalar_values(&obs, op, expected)
                .unwrap_or(false);
            let obs_fmt = crate::assertions::format_scalar_value(&obs);
            let exp_fmt = crate::assertions::format_scalar_value(expected);
            build_eval_result(
                aspec,
                "sql_scalar_assert",
                passed,
                format!("observed {} (expected {} {})", obs_fmt, op, exp_fmt),
                obs,
            )
        }
        None => build_eval_result(
            aspec,
            "sql_scalar_assert",
            false,
            "scalar query returned NULL or non-numeric value".into(),
            Value::Null,
        ),
    })
}

fn observe_rfc3339_timestamp(
    column: &str,
    val: Option<&Value>,
    latest_ts: &mut Option<(DateTime<Utc>, String)>,
) -> Result<(), String> {
    if let Some(Value::String(s)) = val {
        let trimmed = s.trim();
        if trimmed.is_empty() {
            return Ok(());
        }
        let parsed = DateTime::parse_from_rfc3339(trimmed)
            .map(|dt| dt.with_timezone(&Utc))
            .map_err(|_| {
                format!(
                    "Column '{}' value '{}' must be timezone-explicit RFC3339 (e.g. '2026-01-23T15:00:00Z').",
                    column, trimmed
                )
            })?;
        if latest_ts.as_ref().map(|(prev, _)| parsed > *prev).unwrap_or(true) {
            *latest_ts = Some((parsed, trimmed.to_string()));
        }
    }
    Ok(())
}

async fn eval_view_freshness(
    ctx: &SessionContext,
    aspec: &ViewAssertionSpec,
    column: &str,
    max_hours: f64,
    result_cols: Option<&BTreeSet<String>>,
    result_rows: &[Map<String, Value>],
) -> Result<EvaluatedAssertion, String> {
    let mut latest_ts: Option<(DateTime<Utc>, String)> = None;
    if aspec.target == "__result" {
        require_result_column(
            result_cols,
            result_rows,
            column,
            format!(
                "Freshness column '{}' does not exist on target '{}'.",
                column, aspec.target
            ),
        )?;
        for r in result_rows {
            observe_rfc3339_timestamp(column, r.get(column), &mut latest_ts)?;
        }
    } else {
        let (_, mut stream) = open_projected_target_stream(ctx, &aspec.target, &[column], |c| {
            format!("Freshness column '{}' does not exist on target '{}'.", c, aspec.target)
        })
        .await?;
        while let Some(batch_res) = stream.next().await {
            let batch = batch_res.map_err(df_err)?;
            for r in 0..batch.num_rows() {
                let cell = arrow_cell_to_json(batch.column(0), r);
                observe_rfc3339_timestamp(column, Some(&cell), &mut latest_ts)?;
            }
        }
    }
    Ok(match latest_ts {
        Some((ts, raw_str)) => {
            let age_hours = (Utc::now() - ts).num_milliseconds() as f64 / 3_600_000.0;
            let passed = age_hours >= -0.05 && age_hours <= max_hours;
            let detail = if age_hours < -0.05 {
                format!("column '{}' latest='{}' has future timestamp skew (age_hours={:.2}h < -0.05h)", column, raw_str, age_hours)
            } else {
                format!("column '{}' latest='{}' age_hours={:.2}h (max={:.2}h)", column, raw_str, age_hours, max_hours)
            };
            build_eval_result(aspec, "freshness_max_hours", passed, detail, json!(age_hours))
        }
        None => build_eval_result(
            aspec,
            "freshness_max_hours",
            false,
            format!("column '{}' contains no valid RFC3339 timestamps", column),
            Value::Null,
        ),
    })
}

pub async fn eval_single_assertion(
    ctx: &SessionContext,
    aspec: &ViewAssertionSpec,
    result_rows: &[Map<String, Value>],
) -> Result<EvaluatedAssertion, String> {
    eval_single_assertion_with_schema(ctx, aspec, None, result_rows, MAX_VIEW_EVAL_ROWS).await
}

pub(super) async fn eval_single_assertion_with_schema(
    ctx: &SessionContext,
    aspec: &ViewAssertionSpec,
    result_cols: Option<&BTreeSet<String>>,
    result_rows: &[Map<String, Value>],
    max_eval_rows: usize,
) -> Result<EvaluatedAssertion, String> {
    match &aspec.rule {
        ViewAssertionRule::MinRows { value } => {
            eval_view_min_rows(ctx, aspec, *value, result_rows).await
        }
        ViewAssertionRule::MaxNullRatio { column, max_ratio } => {
            eval_view_max_null_ratio(ctx, aspec, column, *max_ratio, result_cols, result_rows).await
        }
        ViewAssertionRule::UniqueKeys { columns } => {
            eval_view_unique_keys(ctx, aspec, columns, result_cols, result_rows, max_eval_rows)
                .await
        }
        ViewAssertionRule::SqlScalarAssert { sql, op, value } => {
            eval_view_sql_scalar(ctx, aspec, sql, op, value).await
        }
        ViewAssertionRule::FreshnessMaxHours { column, max_hours } => {
            eval_view_freshness(ctx, aspec, column, *max_hours, result_cols, result_rows).await
        }
    }
}
