use crate::{execute_analytical_sql, validate_readonly_sql, AnalyticalTableSource};
use anyhow::{anyhow, Result};
use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};
use kernel_store::tables_db::TablesDb;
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
        value: f64,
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

fn value_as_f64(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

fn compare_scalar(observed: f64, op: &str, expected: f64) -> Result<bool> {
    match op.trim() {
        "==" | "=" => Ok((observed - expected).abs() < 1e-9),
        "!=" => Ok((observed - expected).abs() >= 1e-9),
        ">" => Ok(observed > expected),
        ">=" => Ok(observed >= expected),
        "<" => Ok(observed < expected),
        "<=" => Ok(observed <= expected),
        other => Err(anyhow!("unsupported scalar assertion operator '{}'", other)),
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

/// Deterministically execute a suite of CPU data assertions via embedded DataFusion (0 LLM tokens).
pub async fn run_assertion_suite(
    tables_db: &TablesDb,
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
                let sql = format!("SELECT COUNT(*) AS cnt FROM \"{}\"", tbl);
                let res = execute_analytical_sql(tables_db, sources, &sql, 1, timeout_ms).await?;
                let cnt = res
                    .rows
                    .first()
                    .and_then(|r| r.get("cnt"))
                    .and_then(value_as_f64)
                    .unwrap_or(0.0) as usize;
                let passed = cnt >= value;
                AssertionCheckResult {
                    rule_type: "min_rows".into(),
                    passed,
                    detail: format!("row_count={} (required >= {})", cnt, value),
                    observed: json!(cnt),
                }
            }
            AssertionRule::MaxNullRatio { column, max_ratio } => {
                let col = validate_sql_ident(&column)?;
                let sql = format!(
                    "SELECT COUNT(*) AS total, SUM(CASE WHEN \"{}\" IS NULL THEN 1 ELSE 0 END) AS nulls FROM \"{}\"",
                    col, tbl
                );
                let res = execute_analytical_sql(tables_db, sources, &sql, 1, timeout_ms).await?;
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
                let passed = ratio <= max_ratio;
                AssertionCheckResult {
                    rule_type: "max_null_ratio".into(),
                    passed,
                    detail: format!(
                        "column '{}' null_ratio={:.4} (max_ratio={:.4})",
                        col, ratio, max_ratio
                    ),
                    observed: json!(ratio),
                }
            }
            AssertionRule::UniqueKeys { columns } => {
                if columns.is_empty() {
                    return Err(anyhow!("unique_keys assertion requires at least one column"));
                }
                let mut quoted = Vec::with_capacity(columns.len());
                for c in &columns {
                    quoted.push(format!("\"{}\"", validate_sql_ident(c)?));
                }
                let cols_sql = quoted.join(", ");
                let sql = format!(
                    "SELECT COUNT(*) AS dups FROM (SELECT {} FROM \"{}\" GROUP BY {} HAVING COUNT(*) > 1) t",
                    cols_sql, tbl, cols_sql
                );
                let res = execute_analytical_sql(tables_db, sources, &sql, 1, timeout_ms).await?;
                let dups = res
                    .rows
                    .first()
                    .and_then(|r| r.get("dups"))
                    .and_then(value_as_f64)
                    .unwrap_or(0.0) as usize;
                let passed = dups == 0;
                AssertionCheckResult {
                    rule_type: "unique_keys".into(),
                    passed,
                    detail: format!(
                        "keys ({}) duplicate_groups={}",
                        columns.join(", "),
                        dups
                    ),
                    observed: json!(dups),
                }
            }
            AssertionRule::SqlScalarAssert { sql, op, value } => {
                validate_readonly_sql(&sql)?;
                let res = execute_analytical_sql(tables_db, sources, &sql, 1, timeout_ms).await?;
                let first_col = res.columns.first().cloned().unwrap_or_default();
                let obs_opt = res
                    .rows
                    .first()
                    .and_then(|r| r.get(&first_col))
                    .and_then(value_as_f64);
                match obs_opt {
                    Some(obs) => {
                        let passed = compare_scalar(obs, &op, value)?;
                        AssertionCheckResult {
                            rule_type: "sql_scalar_assert".into(),
                            passed,
                            detail: format!("observed={} {} expected={}", obs, op, value),
                            observed: json!(obs),
                        }
                    }
                    None => AssertionCheckResult {
                        rule_type: "sql_scalar_assert".into(),
                        passed: false,
                        detail: "scalar query returned no numeric value".into(),
                        observed: Value::Null,
                    },
                }
            }
            AssertionRule::FreshnessMaxHours { column, max_hours } => {
                let col = validate_sql_ident(&column)?;
                let sql = format!("SELECT MAX(\"{}\") AS latest FROM \"{}\"", col, tbl);
                let res = execute_analytical_sql(tables_db, sources, &sql, 1, timeout_ms).await?;
                let latest_str = res
                    .rows
                    .first()
                    .and_then(|r| r.get("latest"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                match parse_timestamp_utc(latest_str) {
                    Some(ts) => {
                        let age_hours = (Utc::now() - ts).num_seconds() as f64 / 3600.0;
                        let passed = age_hours <= max_hours;
                        AssertionCheckResult {
                            rule_type: "freshness_max_hours".into(),
                            passed,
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
                }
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
    use kernel_store::tables_db::ColumnDef;
    use serde_json::Map;
    use tempfile::tempdir;

    #[test]
    fn helpers_cover_idents_comparators_and_timestamps() {
        assert!(validate_sql_ident("alpha_1").is_ok());
        assert!(validate_sql_ident("bad-col!").is_err());
        assert!(validate_sql_ident("   ").is_err());

        assert_eq!(value_as_f64(&json!(3.5)), Some(3.5));
        assert_eq!(value_as_f64(&json!("4.2")), Some(4.2));
        assert_eq!(value_as_f64(&json!(null)), None);

        assert!(compare_scalar(5.0, "==", 5.0).unwrap());
        assert!(compare_scalar(5.0, "=", 5.0).unwrap());
        assert!(compare_scalar(5.0, "!=", 4.0).unwrap());
        assert!(compare_scalar(5.0, ">", 4.0).unwrap());
        assert!(compare_scalar(5.0, ">=", 5.0).unwrap());
        assert!(compare_scalar(4.0, "<", 5.0).unwrap());
        assert!(compare_scalar(5.0, "<=", 5.0).unwrap());
        assert!(compare_scalar(5.0, "~=", 5.0).is_err());

        assert!(parse_timestamp_utc("2026-01-15T06:00:00Z").is_some());
        assert!(parse_timestamp_utc("2026-01-15 06:00:00").is_some());
        assert!(parse_timestamp_utc("2026-01-15").is_some());
        assert!(parse_timestamp_utc("not-a-date").is_none());
    }

    #[tokio::test]
    async fn runs_all_five_assertion_types_pass_fail_and_error_paths() {
        let dir = tempdir().unwrap();
        let db = TablesDb::open(dir.path()).unwrap();
        db.create_table(
            "samples",
            &[
                ColumnDef {
                    name: "service".into(),
                    col_type: "TEXT".into(),
                },
                ColumnDef {
                    name: "p99_ms".into(),
                    col_type: "REAL".into(),
                },
                ColumnDef {
                    name: "updated_at".into(),
                    col_type: "TEXT".into(),
                },
            ],
        )
        .unwrap();
        db.create_table(
            "empty_samples",
            &[ColumnDef {
                name: "p99_ms".into(),
                col_type: "REAL".into(),
            }],
        )
        .unwrap();

        let now_str = Utc::now().to_rfc3339();
        let mut r1 = Map::new();
        r1.insert("service".into(), json!("SVC-A"));
        r1.insert("p99_ms".into(), json!(142.5));
        r1.insert("updated_at".into(), json!(now_str));
        let mut r2 = Map::new();
        r2.insert("service".into(), json!("SVC-B"));
        r2.insert("p99_ms".into(), json!(195.0));
        r2.insert("updated_at".into(), json!(now_str));
        db.upsert_rows("samples", &[r1, r2]).unwrap();

        // Null / empty rules -> trivial pass
        let empty = run_assertion_suite(&db, &[], "samples", &Value::Null, 5000)
            .await
            .unwrap();
        assert!(empty.passed);
        assert_eq!(empty.total, 0);

        // Invalid rules JSON error
        assert!(run_assertion_suite(&db, &[], "samples", &json!({"bad": 1}), 5000)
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
        let pass_res = run_assertion_suite(&db, &[], "samples", &pass_rules, 5000)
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
        let empty_res = run_assertion_suite(&db, &[], "empty_samples", &empty_rules, 5000)
            .await
            .unwrap();
        assert!(!empty_res.passed);
        assert_eq!(empty_res.passed_count, 1);
        assert_eq!(empty_res.failed_count, 2);

        // Failing duplicate key & stale freshness check
        let mut r3 = Map::new();
        r3.insert("service".into(), json!("SVC-A"));
        r3.insert("p99_ms".into(), Value::Null);
        r3.insert("updated_at".into(), json!("2020-01-01"));
        db.upsert_rows("samples", &[r3]).unwrap();

        let fail_rules = json!([
            { "type": "min_rows", "value": 10 },
            { "type": "max_null_ratio", "column": "p99_ms", "max_ratio": 0.1 },
            { "type": "unique_keys", "columns": ["service"] }
        ]);
        let fail_res = run_assertion_suite(&db, &[], "samples", &fail_rules, 5000)
            .await
            .unwrap();
        assert!(!fail_res.passed);
        assert_eq!(fail_res.failed_count, 3);

        // Empty unique_keys columns errors cleanly
        assert!(run_assertion_suite(
            &db,
            &[],
            "samples",
            &json!([{ "type": "unique_keys", "columns": [] }]),
            5000,
        )
        .await
        .is_err());
    }
}
