use super::sql_security::validate_strict_view_query_sql;
use super::EvaluatedAssertion;
use crate::arrow_cell_to_json;
use chrono::{DateTime, Utc};
use datafusion::prelude::SessionContext;
use kernel_core::view::{
    AssertionSeverity, BaseCoverageSpec, QuerySpec, ViewAssertionRule, ViewAssertionSpec,
    ViewDiagnostic,
};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn df_err(e: datafusion::error::DataFusionError) -> String {
    e.to_string()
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

pub(super) fn eval_row_key_uniqueness(
    block_id: &str,
    row_key: &[String],
    rows: &[Map<String, Value>],
) -> EvaluatedAssertion {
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

async fn collect_base_coverage_keys(
    ctx: &SessionContext,
    bc: &BaseCoverageSpec,
    row_key: &[String],
) -> Result<BTreeSet<String>, String> {
    let sql = format!("SELECT * FROM \"{}\"", bc.input);
    let df = ctx
        .sql_with_options(&sql, crate::readonly_sql_options())
        .await
        .map_err(df_err)?;
    let sch = df.schema().as_arrow().clone();
    for rk in row_key {
        if sch.field_with_name(rk).is_err() {
            return Err(format!(
                "`base_coverage.input` '{}' does not contain row_key column '{}'.",
                bc.input, rk
            ));
        }
    }
    for fcol in bc.where_eq.keys() {
        if sch.field_with_name(fcol).is_err() {
            return Err(format!(
                "`base_coverage.where_eq` column '{}' does not exist on input '{}'.",
                fcol, bc.input
            ));
        }
    }
    let cols: Vec<String> = sch.fields().iter().map(|f| f.name().clone()).collect();
    let batches = df.collect().await.map_err(df_err)?;
    let mut base_keys = BTreeSet::new();
    for batch in &batches {
        for r in 0..batch.num_rows() {
            let mut obj = Map::with_capacity(cols.len());
            for (c, cname) in cols.iter().enumerate() {
                obj.insert(cname.clone(), arrow_cell_to_json(batch.column(c), r));
            }
            let matches_filter = bc
                .where_eq
                .iter()
                .all(|(k, expected)| obj.get(k).unwrap_or(&Value::Null) == expected);
            if matches_filter {
                if let Some(kt) = format_key_tuple(&obj, row_key) {
                    base_keys.insert(kt);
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
    result_rows: &[Map<String, Value>],
) -> Result<EvaluatedAssertion, String> {
    let base_keys = collect_base_coverage_keys(ctx, bc, row_key).await?;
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

async fn load_target_rows(
    ctx: &SessionContext,
    target: &str,
    result_rows: &[Map<String, Value>],
) -> Result<Vec<Map<String, Value>>, String> {
    if target == "__result" {
        return Ok(result_rows.to_vec());
    }
    let q = format!("SELECT * FROM \"{}\"", target);
    let df = ctx
        .sql_with_options(&q, crate::readonly_sql_options())
        .await
        .map_err(df_err)?;
    let cols: Vec<String> = df
        .schema()
        .as_arrow()
        .fields()
        .iter()
        .map(|f| f.name().clone())
        .collect();
    let batches = df.collect().await.map_err(df_err)?;
    let mut rows = Vec::new();
    for b in &batches {
        for r in 0..b.num_rows() {
            let mut obj = Map::with_capacity(cols.len());
            for (c, cname) in cols.iter().enumerate() {
                obj.insert(cname.clone(), arrow_cell_to_json(b.column(c), r));
            }
            rows.push(obj);
        }
    }
    Ok(rows)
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
    result_rows: &[Map<String, Value>],
) -> Result<EvaluatedAssertion, String> {
    let rows = load_target_rows(ctx, &aspec.target, result_rows).await?;
    if let Some(first) = rows.first() {
        if !first.contains_key(column) {
            return Err(format!("Assertion column '{}' does not exist on target '{}'.", column, aspec.target));
        }
    }
    let total = rows.len();
    let nulls = rows
        .iter()
        .filter(|r| matches!(r.get(column), None | Some(Value::Null)))
        .count();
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
    result_rows: &[Map<String, Value>],
) -> Result<EvaluatedAssertion, String> {
    let rows = load_target_rows(ctx, &aspec.target, result_rows).await?;
    if let Some(first) = rows.first() {
        for c in columns {
            if !first.contains_key(c) {
                return Err(format!("Unique key column '{}' does not exist on target '{}'.", c, aspec.target));
            }
        }
    }
    let mut seen = BTreeSet::new();
    let mut dups = 0usize;
    for r in &rows {
        match format_key_tuple(r, columns) {
            None => dups += 1,
            Some(k) => {
                if !seen.insert(k) {
                    dups += 1;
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
    let batches = df.collect().await.map_err(df_err)?;
    let total_rows: usize = batches.iter().map(|b| b.num_rows()).sum();
    if total_rows != 1 || num_cols != 1 {
        return Ok(build_eval_result(
            aspec,
            "sql_scalar_assert",
            false,
            format!(
                "scalar query must return exactly 1 row and 1 column (got {} row(s), {} column(s))",
                total_rows, num_cols
            ),
            json!({ "rows": total_rows, "columns": num_cols }),
        ));
    }
    let obs_opt = batches
        .iter()
        .find(|b| b.num_rows() > 0)
        .map(|b| arrow_cell_to_json(b.column(0), 0))
        .filter(|v| crate::assertions::value_is_valid_numeric(v));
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

async fn eval_view_freshness(
    ctx: &SessionContext,
    aspec: &ViewAssertionSpec,
    column: &str,
    max_hours: f64,
    result_rows: &[Map<String, Value>],
) -> Result<EvaluatedAssertion, String> {
    let rows = load_target_rows(ctx, &aspec.target, result_rows).await?;
    if let Some(first) = rows.first() {
        if !first.contains_key(column) {
            return Err(format!("Freshness column '{}' does not exist on target '{}'.", column, aspec.target));
        }
    }
    let mut latest_ts: Option<(DateTime<Utc>, String)> = None;
    for r in &rows {
        if let Some(Value::String(s)) = r.get(column) {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                continue;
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
                latest_ts = Some((parsed, trimmed.to_string()));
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
    match &aspec.rule {
        ViewAssertionRule::MinRows { value } => {
            let rows = load_target_rows(ctx, &aspec.target, result_rows).await?;
            let cnt = rows.len();
            Ok(build_eval_result(
                aspec,
                "min_rows",
                cnt >= *value,
                format!("row_count={} (required >= {})", cnt, value),
                json!(cnt),
            ))
        }
        ViewAssertionRule::MaxNullRatio { column, max_ratio } => {
            eval_view_max_null_ratio(ctx, aspec, column, *max_ratio, result_rows).await
        }
        ViewAssertionRule::UniqueKeys { columns } => {
            eval_view_unique_keys(ctx, aspec, columns, result_rows).await
        }
        ViewAssertionRule::SqlScalarAssert { sql, op, value } => {
            eval_view_sql_scalar(ctx, aspec, sql, op, value).await
        }
        ViewAssertionRule::FreshnessMaxHours { column, max_hours } => {
            eval_view_freshness(ctx, aspec, column, *max_hours, result_rows).await
        }
    }
}

fn is_non_weakening_rebind(
    old: &ViewAssertionSpec,
    next: &ViewAssertionSpec,
    new_rows: &[Map<String, Value>],
) -> bool {
    if next.severity != AssertionSeverity::Error || old.target != next.target {
        return false;
    }
    let has_col = |c: &str| new_rows.first().is_some_and(|r| r.contains_key(c));
    match (&old.rule, &next.rule) {
        (ViewAssertionRule::MinRows { value: o }, ViewAssertionRule::MinRows { value: n }) => n >= o,
        (
            ViewAssertionRule::MaxNullRatio { column: oc, max_ratio: o },
            ViewAssertionRule::MaxNullRatio { column: nc, max_ratio: n },
        ) => (oc == nc || !has_col(oc)) && n <= o,
        (
            ViewAssertionRule::FreshnessMaxHours { column: oc, max_hours: o },
            ViewAssertionRule::FreshnessMaxHours { column: nc, max_hours: n },
        ) => (oc == nc || !has_col(oc)) && n <= o,
        (
            ViewAssertionRule::UniqueKeys { columns: o },
            ViewAssertionRule::UniqueKeys { columns: n },
        ) => {
            !n.is_empty()
                && n.len() <= o.len()
                && (n.iter().all(|c| o.contains(c)) || o.iter().any(|c| !has_col(c)))
        }
        _ => false,
    }
}

pub(super) async fn check_red_flip_ban(
    qname: &str,
    old_q: &QuerySpec,
    new_q: &QuerySpec,
    new_ctx: &SessionContext,
    new_rows: &[Map<String, Value>],
    issues: &mut Vec<ViewDiagnostic>,
) {
    if old_q.base_coverage.is_some() && new_q.base_coverage.is_none() {
        issues.push(ViewDiagnostic {
            severity: "error".into(),
            code: "ASSERTION_RATCHET_BLOCKED".into(),
            path: format!("$.queries.{}.base_coverage", qname),
            message: "Cannot remove existing `base_coverage` guard (Red-Flip Ban).".into(),
            allowed: Vec::new(),
            available_columns: Vec::new(),
            did_you_mean: None,
            fix_hint: Some("Keep `base_coverage` enabled so SQL filters cannot silently hide failing rows.".into()),
            example: None,
        });
    }

    let new_by_id: BTreeMap<&str, &ViewAssertionSpec> =
        new_q.assertions.iter().map(|a| (a.id.as_str(), a)).collect();

    for old_a in &old_q.assertions {
        if old_a.severity != AssertionSeverity::Error {
            continue;
        }
        let unchanged_or_stricter = match new_by_id.get(old_a.id.as_str()) {
            Some(&na)
                if (na.severity, &na.target, &na.rule)
                    == (old_a.severity, &old_a.target, &old_a.rule) =>
            {
                true
            }
            Some(&na) if is_non_weakening_rebind(old_a, na, new_rows) => {
                eval_single_assertion(new_ctx, na, new_rows)
                    .await
                    .map(|r| r.passed)
                    .unwrap_or(false)
            }
            _ => false,
        };
        if unchanged_or_stricter {
            continue;
        }
        let old_passes_on_new = eval_single_assertion(new_ctx, old_a, new_rows)
            .await
            .map(|r| r.passed)
            .unwrap_or(false);
        if !old_passes_on_new {
            issues.push(ViewDiagnostic {
                severity: "error".into(),
                code: "ASSERTION_RATCHET_BLOCKED".into(),
                path: format!("$.queries.{}.assertions", qname),
                message: format!(
                    "Red-Flip Ban blocked removing or relaxing failing error assertion '{}' on query '{}'.",
                    old_a.id, qname
                ),
                allowed: Vec::new(),
                available_columns: Vec::new(),
                did_you_mean: None,
                fix_hint: Some(
                    "Fix the underlying data or SQL calculation so the assertion passes; never delete or weaken a red assertion.".into(),
                ),
                example: None,
            });
        }
    }
}
