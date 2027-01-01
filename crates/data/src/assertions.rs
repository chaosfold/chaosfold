use crate::{execute_analytical_sql, validate_readonly_sql, AnalyticalTableSource};
use anyhow::{anyhow, Result};
use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AssertionRule {
    MinRows {
        value: usize,
    },
    MaxNullRatio {
        column: String,
        max_ratio: f64,
    },
    UniqueKeys {
        columns: Vec<String>,
    },
    SqlScalarAssert {
        sql: String,
        op: String,
        value: Value,
    },
    FreshnessMaxHours {
        column: String,
        max_hours: f64,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssertionCheckResult {
    pub rule_type: String,
    pub passed: bool,
    pub detail: String,
    pub observed: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssertionSuiteResult {
    pub passed: bool,
    pub total: usize,
    pub passed_count: usize,
    pub failed_count: usize,
    pub checks: Vec<AssertionCheckResult>,
}

fn validate_sql_ident(raw: &str) -> Result<&str> {
    let s = raw.trim();
    if s.is_empty()
        || !s
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return Err(anyhow!("invalid SQL identifier in assertion: '{}'", raw));
    }
    Ok(s)
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct NormalizedDecimal {
    neg: bool,
    int_digits: String,
    frac_digits: String,
}

impl Ord for NormalizedDecimal {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        let mag = |a: &Self, b: &Self| {
            a.int_digits
                .len()
                .cmp(&b.int_digits.len())
                .then_with(|| a.int_digits.cmp(&b.int_digits))
                .then_with(|| a.frac_digits.cmp(&b.frac_digits))
        };
        match (self.neg, other.neg) {
            (true, false) => std::cmp::Ordering::Less,
            (false, true) => std::cmp::Ordering::Greater,
            (false, false) => mag(self, other),
            (true, true) => mag(other, self),
        }
    }
}

impl PartialOrd for NormalizedDecimal {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

fn parse_normalized_decimal_str(raw: &str) -> Option<NormalizedDecimal> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    let (neg, unsigned) = if let Some(rest) = s.strip_prefix('-') {
        (true, rest)
    } else if let Some(rest) = s.strip_prefix('+') {
        (false, rest)
    } else {
        (false, s)
    };
    let (mantissa, exp) = match unsigned.split_once(['e', 'E']) {
        Some((m, e)) => (m, e.parse::<i32>().ok()?),
        None => (unsigned, 0),
    };
    if !(-1000..=1000).contains(&exp) {
        return None;
    }
    let (raw_int, raw_frac) = match mantissa.split_once('.') {
        Some((i, f)) => (i, f),
        None => (mantissa, ""),
    };
    if (raw_int.is_empty() && raw_frac.is_empty())
        || !raw_int.bytes().all(|b| b.is_ascii_digit())
        || !raw_frac.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let mut digits = String::with_capacity(raw_int.len() + raw_frac.len());
    digits.push_str(raw_int);
    digits.push_str(raw_frac);
    let int_len = i32::try_from(raw_int.len()).ok()?;
    let point = int_len.checked_add(exp)?;
    let (int_raw, frac_raw) = if point <= 0 {
        let pad = point.unsigned_abs() as usize;
        if pad > 2000 {
            return None;
        }
        let zeros = "0".repeat(pad);
        (String::new(), format!("{zeros}{digits}"))
    } else if (point as usize) >= digits.len() {
        let pad = (point as usize) - digits.len();
        if pad > 2000 {
            return None;
        }
        let zeros = "0".repeat(pad);
        (format!("{digits}{zeros}"), String::new())
    } else {
        let p = point as usize;
        (digits[..p].to_string(), digits[p..].to_string())
    };
    let int_trimmed = int_raw.trim_start_matches('0');
    let int_digits = if int_trimmed.is_empty() {
        "0".to_string()
    } else {
        int_trimmed.to_string()
    };
    let frac_digits = frac_raw.trim_end_matches('0').to_string();
    let is_zero = int_digits == "0" && frac_digits.is_empty();
    Some(NormalizedDecimal {
        neg: neg && !is_zero,
        int_digits,
        frac_digits,
    })
}

fn is_non_integer_json_float(v: &Value) -> bool {
    matches!(v, Value::Number(n) if !n.is_i64() && !n.is_u64())
}

fn parse_scalar_decimal(v: &Value) -> Option<NormalizedDecimal> {
    match v {
        Value::Number(n) => {
            if n.as_f64().is_some_and(|f| !f.is_finite()) {
                return None;
            }
            parse_normalized_decimal_str(&n.to_string())
        }
        Value::String(s) => parse_normalized_decimal_str(s),
        _ => None,
    }
}

pub(crate) fn value_is_valid_numeric(v: &Value) -> bool {
    parse_scalar_decimal(v).is_some()
}

pub(crate) fn format_scalar_value(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// Lossless scalar numeric comparator (`P2-05`): compares exact integers (`Int64`, `UInt64`) and
/// arbitrary-precision decimals (`Decimal128/256`) without `f64` precision loss, using `1e-9`
/// tolerance strictly for floating-point equality when both sides are JSON floats.
pub(crate) fn compare_scalar_values(observed: &Value, op: &str, expected: &Value) -> Result<bool> {
    let obs_dec = parse_scalar_decimal(observed)
        .ok_or_else(|| anyhow!("observed scalar '{}' is not a valid finite numeric value", observed))?;
    let exp_dec = parse_scalar_decimal(expected)
        .ok_or_else(|| anyhow!("expected scalar '{}' is not a valid finite numeric value", expected))?;
    let both_floats = is_non_integer_json_float(observed) && is_non_integer_json_float(expected);
    match op.trim() {
        "==" | "=" => {
            if both_floats {
                if let (Some(a), Some(b)) = (value_as_f64(observed), value_as_f64(expected)) {
                    return Ok((a - b).abs() < 1e-9);
                }
            }
            Ok(obs_dec == exp_dec)
        }
        "!=" => {
            if both_floats {
                if let (Some(a), Some(b)) = (value_as_f64(observed), value_as_f64(expected)) {
                    return Ok((a - b).abs() >= 1e-9);
                }
            }
            Ok(obs_dec != exp_dec)
        }
        ">" => Ok(obs_dec > exp_dec),
        ">=" => Ok(obs_dec >= exp_dec),
        "<" => Ok(obs_dec < exp_dec),
        "<=" => Ok(obs_dec <= exp_dec),
        other => Err(anyhow!("unsupported scalar assertion operator '{}'", other)),
    }
}

fn value_as_f64(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

fn parse_timestamp_utc(raw: &str) -> Option<DateTime<Utc>> {
    let s = raw.trim();
    if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
        return Some(dt.with_timezone(&Utc));
    }
    if let Ok(ndt) = NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S") {
        return Some(DateTime::from_naive_utc_and_offset(ndt, Utc));
    }
    if let Ok(nd) = NaiveDate::parse_from_str(s, "%Y-%m-%d") {
        let ndt = nd.and_hms_opt(0, 0, 0)?;
        return Some(DateTime::from_naive_utc_and_offset(ndt, Utc));
    }
    None
}

async fn eval_min_rows(
    sources: &[AnalyticalTableSource],
    tbl: &str,
    value: usize,
    timeout_ms: u64,
) -> Result<AssertionCheckResult> {
    let sql = format!("SELECT COUNT(*) AS cnt FROM \"{}\"", tbl);
    let res = execute_analytical_sql(sources, &sql, 1, timeout_ms).await?;
    let cnt = res
        .rows
        .first()
        .and_then(|r| r.get("cnt"))
        .and_then(value_as_f64)
        .unwrap_or(0.0) as usize;
    Ok(AssertionCheckResult {
        rule_type: "min_rows".into(),
        passed: cnt >= value,
        detail: format!("row_count={} (required >= {})", cnt, value),
        observed: json!(cnt),
    })
}

async fn eval_max_null_ratio(
    sources: &[AnalyticalTableSource],
    tbl: &str,
    column: &str,
    max_ratio: f64,
    timeout_ms: u64,
) -> Result<AssertionCheckResult> {
    let col = validate_sql_ident(column)?;
    let sql = format!(
        "SELECT COUNT(*) AS total, SUM(CASE WHEN \"{}\" IS NULL THEN 1 ELSE 0 END) AS nulls FROM \"{}\"",
        col, tbl
    );
    let res = execute_analytical_sql(sources, &sql, 1, timeout_ms).await?;
    let total = res
        .rows
        .first()
        .and_then(|r| r.get("total"))
        .and_then(value_as_f64)
        .unwrap_or(0.0);
    let nulls = res
        .rows
        .first()
        .and_then(|r| r.get("nulls"))
        .and_then(value_as_f64)
        .unwrap_or(0.0);
    let ratio = if total <= 0.0 { 0.0 } else { nulls / total };
    Ok(AssertionCheckResult {
        rule_type: "max_null_ratio".into(),
        passed: ratio <= max_ratio,
        detail: format!(
            "column '{}' null_ratio={:.4} (max_ratio={:.4})",
            col, ratio, max_ratio
        ),
        observed: json!(ratio),
    })
}

async fn eval_unique_keys(
    sources: &[AnalyticalTableSource],
    tbl: &str,
    columns: &[String],
    timeout_ms: u64,
) -> Result<AssertionCheckResult> {
    if columns.is_empty() {
        return Err(anyhow!("unique_keys assertion requires at least one column"));
    }
    let mut quoted = Vec::with_capacity(columns.len());
    for c in columns {
        quoted.push(format!("\"{}\"", validate_sql_ident(c)?));
    }
    let cols_sql = quoted.join(", ");
    let sql = format!(
        "SELECT COUNT(*) AS dups FROM (SELECT {} FROM \"{}\" GROUP BY {} HAVING COUNT(*) > 1) t",
        cols_sql, tbl, cols_sql
    );
    let res = execute_analytical_sql(sources, &sql, 1, timeout_ms).await?;
    let dups = res
        .rows
        .first()
        .and_then(|r| r.get("dups"))
        .and_then(value_as_f64)
        .unwrap_or(0.0) as usize;
    Ok(AssertionCheckResult {
        rule_type: "unique_keys".into(),
        passed: dups == 0,
        detail: format!(
            "keys ({}) duplicate_groups={}",
            columns.join(", "),
            dups
        ),
        observed: json!(dups),
    })
}

async fn eval_sql_scalar_assert(
    sources: &[AnalyticalTableSource],
    sql: &str,
    op: &str,
    expected: &Value,
    timeout_ms: u64,
) -> Result<AssertionCheckResult> {
    validate_readonly_sql(sql)?;
    let res = execute_analytical_sql(sources, sql, 2, timeout_ms).await?;
    if res.columns.len() != 1 || res.rows.len() != 1 || res.truncated {
        return Ok(AssertionCheckResult {
            rule_type: "sql_scalar_assert".into(),
            passed: false,
            detail: format!(
                "scalar query must return exactly 1 column and 1 non-truncated row (got {} column(s), {} row(s), truncated={})",
                res.columns.len(),
                res.rows.len(),
                res.truncated
            ),
            observed: Value::Null,
        });
    }
    let first_col = &res.columns[0];
    let obs_opt = res
        .rows
        .first()
        .and_then(|r| r.get(first_col))
        .filter(|v| value_is_valid_numeric(v));
    Ok(match obs_opt {
        Some(obs) => AssertionCheckResult {
            rule_type: "sql_scalar_assert".into(),
            passed: compare_scalar_values(obs, op, expected)?,
            detail: format!(
                "observed={} {} expected={}",
                format_scalar_value(obs),
                op,
                format_scalar_value(expected)
            ),
            observed: obs.clone(),
        },
        None => AssertionCheckResult {
            rule_type: "sql_scalar_assert".into(),
            passed: false,
            detail: "scalar query returned no numeric value".into(),
            observed: Value::Null,
        },
    })
}

async fn eval_freshness_max_hours(
    sources: &[AnalyticalTableSource],
    tbl: &str,
    column: &str,
    max_hours: f64,
    timeout_ms: u64,
) -> Result<AssertionCheckResult> {
    let col = validate_sql_ident(column)?;
    let sql = format!("SELECT MAX(\"{}\") AS latest FROM \"{}\"", col, tbl);
    let res = execute_analytical_sql(sources, &sql, 1, timeout_ms).await?;
    let latest_str = res
        .rows
        .first()
        .and_then(|r| r.get("latest"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    Ok(match parse_timestamp_utc(latest_str) {
        Some(ts) => {
            let age_hours = (Utc::now() - ts).num_seconds() as f64 / 3600.0;
            AssertionCheckResult {
                rule_type: "freshness_max_hours".into(),
                passed: age_hours <= max_hours,
                detail: format!(
                    "column '{}' latest='{}' age_hours={:.2} (max_hours={:.2})",
                    col, latest_str, age_hours, max_hours
                ),
                observed: json!(age_hours),
            }
        }
        None => AssertionCheckResult {
            rule_type: "freshness_max_hours".into(),
            passed: false,
            detail: format!(
                "column '{}' latest='{}' is not a parseable timestamp",
                col, latest_str
            ),
            observed: json!(latest_str),
        },
    })
}

/// Deterministically execute a suite of CPU data assertions via embedded DataFusion (0 LLM tokens).
pub async fn run_assertion_suite(
    sources: &[AnalyticalTableSource],
    target_table: &str,
    rules_json: &Value,
    timeout_ms: u64,
) -> Result<AssertionSuiteResult> {
    let rules: Vec<AssertionRule> = if rules_json.is_null() {
        Vec::new()
    } else {
        serde_json::from_value(rules_json.clone())
            .map_err(|e| anyhow!("invalid assertions array: {}", e))?
    };

    if rules.is_empty() {
        return Ok(AssertionSuiteResult {
            passed: true,
            total: 0,
            passed_count: 0,
            failed_count: 0,
            checks: Vec::new(),
        });
    }

    let tbl = validate_sql_ident(target_table)?;
    let mut checks = Vec::with_capacity(rules.len());

    for rule in rules {
        let check = match rule {
            AssertionRule::MinRows { value } => {
                eval_min_rows(sources, tbl, value, timeout_ms).await?
            }
            AssertionRule::MaxNullRatio { column, max_ratio } => {
                eval_max_null_ratio(sources, tbl, &column, max_ratio, timeout_ms).await?
            }
            AssertionRule::UniqueKeys { columns } => {
                eval_unique_keys(sources, tbl, &columns, timeout_ms).await?
            }
            AssertionRule::SqlScalarAssert { sql, op, value } => {
                eval_sql_scalar_assert(sources, &sql, &op, &value, timeout_ms).await?
            }
            AssertionRule::FreshnessMaxHours { column, max_hours } => {
                eval_freshness_max_hours(sources, tbl, &column, max_hours, timeout_ms).await?
            }
        };
        checks.push(check);
    }

    let total = checks.len();
    let passed_count = checks.iter().filter(|c| c.passed).count();
    let failed_count = total - passed_count;
    Ok(AssertionSuiteResult {
        passed: failed_count == 0,
        total,
        passed_count,
        failed_count,
        checks,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ingest_tabular_bytes_to_parquet, AnalyticalFormat};
    use tempfile::tempdir;

    #[test]
    fn helpers_cover_idents_comparators_and_timestamps() {
        assert!(validate_sql_ident("alpha_1").is_ok());
        assert!(validate_sql_ident("bad-col!").is_err());
        assert!(validate_sql_ident("   ").is_err());

        assert_eq!(value_as_f64(&json!(3.5)), Some(3.5));
        assert_eq!(value_as_f64(&json!("4.2")), Some(4.2));
        assert_eq!(value_as_f64(&json!(null)), None);

        assert!(compare_scalar_values(&json!(5.0), "==", &json!(5.0)).unwrap());
        assert!(compare_scalar_values(&json!(5.0), "=", &json!(5.0)).unwrap());
        assert!(compare_scalar_values(&json!(5.0), "!=", &json!(4.0)).unwrap());
        assert!(compare_scalar_values(&json!(5.0), ">", &json!(4.0)).unwrap());
        assert!(compare_scalar_values(&json!(5.0), ">=", &json!(5.0)).unwrap());
        assert!(compare_scalar_values(&json!(4.0), "<", &json!(5.0)).unwrap());
        assert!(compare_scalar_values(&json!(5.0), "<=", &json!(5.0)).unwrap());
        assert!(compare_scalar_values(&json!(5.0), "~=", &json!(5.0)).is_err());
        assert!(!compare_scalar_values(&json!(9007199254740993i64), "=", &json!(9007199254740992i64)).unwrap());
        assert!(compare_scalar_values(&json!(9007199254740993i64), ">", &json!(9007199254740992i64)).unwrap());
        assert!(compare_scalar_values(&json!("-1.5e2"), "=", &json!("-150.00")).unwrap());
        assert!(compare_scalar_values(&json!("+0.00"), "=", &json!(0)).unwrap());
        assert!(compare_scalar_values(&json!("-10"), "<", &json!("-2")).unwrap());
        assert!(compare_scalar_values(&json!("1e-3"), "=", &json!("0.001")).unwrap());
        assert!(compare_scalar_values(&json!("not-a-num"), "=", &json!(1)).is_err());
        assert!(compare_scalar_values(&json!(1), "=", &json!("1e9999")).is_err());
        assert!(compare_scalar_values(&json!(true), "=", &json!(1)).is_err());
        assert!(compare_scalar_values(&json!(""), "=", &json!(1)).is_err());

        assert!(parse_timestamp_utc("2026-01-15T06:00:00Z").is_some());
        assert!(parse_timestamp_utc("2026-01-15 06:00:00").is_some());
        assert!(parse_timestamp_utc("2026-01-15").is_some());
        assert!(parse_timestamp_utc("not-a-date").is_none());
    }

    async fn write_parquet_source(
        dir: &std::path::Path,
        table_name: &str,
        rows_jsonl: &str,
    ) -> AnalyticalTableSource {
        let out = ingest_tabular_bytes_to_parquet(rows_jsonl.as_bytes(), Some("jsonl"), 1000, 5000)
            .await
            .unwrap();
        let path = dir.join(format!("{}.parquet", table_name));
        std::fs::write(&path, out.parquet_bytes).unwrap();
        AnalyticalTableSource {
            table_name: table_name.into(),
            asset_id: None,
            asset_uri: None,
            title: table_name.into(),
            format: AnalyticalFormat::Parquet,
            location: path.to_string_lossy().to_string(),
            source_kind: "local_fs".into(),
            publication_id: None,
            content_hash: None,
            narrowed_subpath: false,
        }
    }

    #[tokio::test]
    async fn runs_all_five_assertion_types_pass_fail_and_error_paths() {
        let dir = tempdir().unwrap();
        let now_str = Utc::now().to_rfc3339();
        let pass_jsonl = format!(
            "{}\n{}\n",
            json!({"service": "SVC-A", "p99_ms": 142.5, "updated_at": now_str}),
            json!({"service": "SVC-B", "p99_ms": 195.0, "updated_at": now_str}),
        );
        let samples_src = write_parquet_source(dir.path(), "samples", &pass_jsonl).await;
        let empty_csv = dir.path().join("empty_samples.csv");
        std::fs::write(&empty_csv, "p99_ms\n").unwrap();
        let empty_src = AnalyticalTableSource {
            table_name: "empty_samples".into(),
            asset_id: None,
            asset_uri: None,
            title: "empty_samples".into(),
            format: AnalyticalFormat::Csv,
            location: empty_csv.to_string_lossy().to_string(),
            source_kind: "local_fs".into(),
            publication_id: None,
            content_hash: None,
            narrowed_subpath: false,
        };
        let sources = vec![samples_src, empty_src.clone()];

        // Null / empty rules -> trivial pass
        let empty = run_assertion_suite(&sources, "samples", &Value::Null, 5000)
            .await
            .unwrap();
        assert!(empty.passed);
        assert_eq!(empty.total, 0);

        // Invalid rules JSON error
        assert!(run_assertion_suite(&sources, "samples", &json!({"bad": 1}), 5000)
            .await
            .is_err());

        // Passing full 5-rule suite
        let pass_rules = json!([
            { "type": "min_rows", "value": 2 },
            { "type": "max_null_ratio", "column": "p99_ms", "max_ratio": 0.05 },
            { "type": "unique_keys", "columns": ["service"] },
            { "type": "sql_scalar_assert", "sql": "SELECT MIN(p99_ms) FROM samples", "op": ">", "value": 100.0 },
            { "type": "freshness_max_hours", "column": "updated_at", "max_hours": 2.0 }
        ]);
        let pass_res = run_assertion_suite(&sources, "samples", &pass_rules, 5000)
            .await
            .unwrap();
        assert!(pass_res.passed);
        assert_eq!(pass_res.passed_count, 5);
        assert_eq!(pass_res.failed_count, 0);

        // Empty table covers total <= 0.0 null ratio branch + null scalar & unparseable freshness
        let empty_rules = json!([
            { "type": "max_null_ratio", "column": "p99_ms", "max_ratio": 0.0 },
            { "type": "sql_scalar_assert", "sql": "SELECT MIN(p99_ms) FROM empty_samples", "op": ">", "value": 0.0 },
            { "type": "freshness_max_hours", "column": "p99_ms", "max_hours": 1.0 }
        ]);
        let empty_res = run_assertion_suite(&sources, "empty_samples", &empty_rules, 5000)
            .await
            .unwrap();
        assert!(!empty_res.passed);
        assert_eq!(empty_res.passed_count, 1);
        assert_eq!(empty_res.failed_count, 2);

        // Failing duplicate key & stale freshness check
        let fail_jsonl = format!(
            "{}{}\n",
            pass_jsonl,
            json!({"service": "SVC-A", "p99_ms": null, "updated_at": "2020-01-01"}),
        );
        let fail_src = write_parquet_source(dir.path(), "samples_fail", &fail_jsonl).await;
        let fail_rules = json!([
            { "type": "min_rows", "value": 10 },
            { "type": "max_null_ratio", "column": "p99_ms", "max_ratio": 0.1 },
            { "type": "unique_keys", "columns": ["service"] }
        ]);
        let fail_res = run_assertion_suite(&[fail_src.clone()], "samples_fail", &fail_rules, 5000)
            .await
            .unwrap();
        assert!(!fail_res.passed);
        assert_eq!(fail_res.failed_count, 3);

        // Empty unique_keys columns errors cleanly
        assert!(run_assertion_suite(
            &[fail_src],
            "samples_fail",
            &json!([{ "type": "unique_keys", "columns": [] }]),
            5000,
        )
        .await
        .is_err());

        // P2-05: sql_scalar_assert MUST fail when query returns multiple rows or multiple columns
        let multi_rules = json!([
            { "type": "sql_scalar_assert", "sql": "SELECT p99_ms FROM samples", "op": ">", "value": 0.0 },
            { "type": "sql_scalar_assert", "sql": "SELECT MIN(p99_ms), MAX(p99_ms) FROM samples", "op": ">", "value": 0.0 }
        ]);
        let multi_res = run_assertion_suite(&sources, "samples", &multi_rules, 5000)
            .await
            .unwrap();
        assert!(!multi_res.passed);
        assert_eq!(multi_res.failed_count, 2);
        assert!(multi_res.checks[0].detail.contains("1 non-truncated row"));
        assert!(multi_res.checks[1].detail.contains("1 column"));
    }

    #[test]
    fn shared_exact_decimal_vectors_verify_scalar_assertion_comparator() {
        let fixture: Value = serde_json::from_str(include_str!(
            "../../../fixtures/exact_decimal_vectors.json"
        ))
        .expect("valid exact decimal fixture");

        for case in fixture["rust_assertion_cmp"]
            .as_array()
            .expect("rust_assertion_cmp")
        {
            let id = case["id"].as_str().unwrap();
            let op = case["op"].as_str().unwrap();
            let expect_pass = case["expect_pass"].as_bool().unwrap();
            let got = compare_scalar_values(&case["observed"], op, &case["expected"])
                .unwrap_or_else(|e| panic!("assertion cmp {id} errored: {e}"));
            assert_eq!(got, expect_pass, "assertion cmp mismatch for {id}");
        }

        for bad in fixture["invalid_or_mixed"]
            .as_array()
            .expect("invalid_or_mixed")
        {
            let id = bad["id"].as_str().unwrap();
            assert!(
                !value_is_valid_numeric(&bad["input"]),
                "invalid decimal {id} must not validate as numeric"
            );
        }
    }
}
