use super::field_parsers::{check_unknown_fields, err_diag, opt_string, require_non_empty_str};
use super::types::{
    AssertionSeverity, BaseCoverageSpec, ViewAssertionRule, ViewAssertionSpec, ViewDiagnostic,
};
use super::{is_valid_sql_alias, suggest_closest};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};

fn parse_where_eq_map(
    bobj: &Map<String, Value>,
    bpath: &str,
    issues: &mut Vec<ViewDiagnostic>,
) -> BTreeMap<String, Value> {
    let mut where_eq = BTreeMap::new();
    match bobj.get("where_eq") {
        None | Some(Value::Null) => {}
        Some(Value::Object(m)) => {
            for (col, val) in m {
                if !is_valid_sql_alias(col) {
                    issues.push(err_diag(
                        "INVALID_COLUMN_IDENT",
                        format!("{}.where_eq.{}", bpath, col),
                        format!("Invalid column identifier '{}' in `where_eq`.", col),
                        &[],
                        None,
                        None,
                        None,
                    ));
                } else if matches!(val, Value::String(_) | Value::Number(_) | Value::Bool(_) | Value::Null) {
                    where_eq.insert(col.clone(), val.clone());
                } else {
                    issues.push(err_diag(
                        "INVALID_TYPE",
                        format!("{}.where_eq.{}", bpath, col),
                        "`where_eq` filter values must be scalar (string, number, boolean, or null).".into(),
                        &[],
                        None,
                        None,
                        None,
                    ));
                }
            }
        }
        Some(_) => {
            issues.push(err_diag(
                "INVALID_TYPE",
                format!("{}.where_eq", bpath),
                "`where_eq` must be a JSON object mapping column names to scalar values.".into(),
                &[],
                None,
                None,
                None,
            ));
        }
    }
    where_eq
}

pub(crate) fn parse_base_coverage(
    qobj: &Map<String, Value>,
    qpath: &str,
    input_aliases: &[&str],
    issues: &mut Vec<ViewDiagnostic>,
) -> Option<BaseCoverageSpec> {
    let raw = qobj.get("base_coverage")?;
    if raw.is_null() {
        return None;
    }
    let bpath = format!("{}.base_coverage", qpath);
    let Some(bobj) = raw.as_object() else {
        issues.push(err_diag(
            "INVALID_TYPE",
            bpath,
            "`base_coverage` must be an object `{ \"input\": \"<alias>\", \"where_eq\"?: {...} }`.".into(),
            &[],
            None,
            None,
            None,
        ));
        return None;
    };
    check_unknown_fields(bobj, &bpath, "BaseCoverageSpec", &["input", "where_eq"], issues);
    let input = require_non_empty_str(bobj, "input", &bpath, issues);
    if !input.is_empty() && !input_aliases.contains(&input.as_str()) {
        let sug = suggest_closest(&input, input_aliases);
        issues.push(err_diag(
            "UNKNOWN_INPUT_ALIAS",
            format!("{}.input", bpath),
            format!("`base_coverage.input` '{}' is not declared in `inputs`.", input),
            input_aliases,
            sug,
            Some("Reference one of the aliases declared in `inputs`.".into()),
            None,
        ));
    }
    let where_eq = parse_where_eq_map(bobj, &bpath, issues);
    Some(BaseCoverageSpec { input, where_eq })
}

fn parse_single_assertion(
    obj: &Map<String, Value>,
    ipath: &str,
    allowed_targets: &[&str],
    seen_ids: &mut BTreeSet<String>,
    issues: &mut Vec<ViewDiagnostic>,
) -> Option<ViewAssertionSpec> {
    check_unknown_fields(
        obj,
        ipath,
        "ViewAssertionSpec",
        &["id", "label", "description", "severity", "target", "rule"],
        issues,
    );
    let id = require_non_empty_str(obj, "id", ipath, issues);
    if !id.is_empty() && !seen_ids.insert(id.clone()) {
        issues.push(err_diag(
            "DUPLICATE_ASSERTION_ID",
            format!("{}.id", ipath),
            format!("Duplicate assertion id '{}'. Each assertion requires a unique stable id.", id),
            &[],
            None,
            None,
            None,
        ));
    }
    let label = opt_string(obj, "label", ipath, issues);
    let description = opt_string(obj, "description", ipath, issues);
    let severity = match obj.get("severity") {
        None | Some(Value::Null) => AssertionSeverity::Error,
        Some(Value::String(s)) if s == "error" => AssertionSeverity::Error,
        Some(Value::String(s)) if s == "warn" => AssertionSeverity::Warn,
        Some(other) => {
            let allowed = ["error", "warn"];
            let sug = other.as_str().and_then(|s| suggest_closest(s, &allowed));
            issues.push(err_diag(
                "INVALID_ENUM",
                format!("{}.severity", ipath),
                format!("Invalid assertion severity {} (expected 'error' or 'warn').", other),
                &allowed,
                sug,
                None,
                None,
            ));
            AssertionSeverity::Error
        }
    };
    let target = match opt_string(obj, "target", ipath, issues) {
        None => "__result".into(),
        Some(t) => {
            if !allowed_targets.contains(&t.as_str()) {
                let sug = suggest_closest(&t, allowed_targets);
                issues.push(err_diag(
                    "UNKNOWN_ASSERTION_TARGET",
                    format!("{}.target", ipath),
                    format!("Assertion target '{}' must be '__result' or a declared input alias.", t),
                    allowed_targets,
                    sug,
                    None,
                    None,
                ));
            }
            t
        }
    };
    let rule = parse_assertion_rule(obj.get("rule"), &format!("{}.rule", ipath), issues)?;
    Some(ViewAssertionSpec {
        id,
        label,
        description,
        severity,
        target,
        rule,
    })
}

pub(crate) fn parse_assertions(
    qobj: &Map<String, Value>,
    qpath: &str,
    input_aliases: &[&str],
    issues: &mut Vec<ViewDiagnostic>,
) -> Vec<ViewAssertionSpec> {
    let Some(raw) = qobj.get("assertions").filter(|v| !v.is_null()) else {
        return Vec::new();
    };
    let apath = format!("{}.assertions", qpath);
    let Some(arr) = raw.as_array() else {
        issues.push(err_diag("INVALID_TYPE", apath, "`assertions` must be an array.".into(), &[], None, None, None));
        return Vec::new();
    };
    let mut seen_ids = BTreeSet::new();
    let mut out = Vec::new();
    let mut allowed_targets: Vec<&str> = vec!["__result"];
    allowed_targets.extend_from_slice(input_aliases);

    for (idx, item) in arr.iter().enumerate() {
        let ipath = format!("{}[{}]", apath, idx);
        let Some(obj) = item.as_object() else {
            issues.push(err_diag("INVALID_TYPE", ipath, "Assertion item must be an object.".into(), &[], None, None, None));
            continue;
        };
        if let Some(spec) = parse_single_assertion(obj, &ipath, &allowed_targets, &mut seen_ids, issues) {
            out.push(spec);
        }
    }
    out
}

fn parse_unique_keys_rule(
    robj: &Map<String, Value>,
    rpath: &str,
    issues: &mut Vec<ViewDiagnostic>,
) -> ViewAssertionRule {
    check_unknown_fields(robj, rpath, "UniqueKeysRule", &["type", "columns"], issues);
    let mut columns = Vec::new();
    match robj.get("columns").and_then(Value::as_array) {
        Some(arr) if !arr.is_empty() => {
            for (i, c) in arr.iter().enumerate() {
                match c.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    Some(s) => columns.push(s.to_string()),
                    None => issues.push(err_diag(
                        "INVALID_TYPE",
                        format!("{}.columns[{}]", rpath, i),
                        "Column name must be a non-empty string.".into(),
                        &[],
                        None,
                        None,
                        None,
                    )),
                }
            }
        }
        _ => issues.push(err_diag(
            "INVALID_TYPE",
            format!("{}.columns", rpath),
            "`unique_keys.columns` must be a non-empty array of column names.".into(),
            &[],
            None,
            None,
            None,
        )),
    }
    ViewAssertionRule::UniqueKeys { columns }
}

fn parse_sql_scalar_rule(
    robj: &Map<String, Value>,
    rpath: &str,
    issues: &mut Vec<ViewDiagnostic>,
) -> ViewAssertionRule {
    check_unknown_fields(robj, rpath, "SqlScalarAssertRule", &["type", "sql", "op", "value"], issues);
    let sql = require_non_empty_str(robj, "sql", rpath, issues);
    let op = require_non_empty_str(robj, "op", rpath, issues);
    let allowed_ops = ["==", "=", "!=", ">", ">=", "<", "<="];
    if !op.is_empty() && !allowed_ops.contains(&op.as_str()) {
        issues.push(err_diag(
            "INVALID_ENUM",
            format!("{}.op", rpath),
            format!("Unsupported scalar operator '{}'.", op),
            &allowed_ops,
            None,
            None,
            None,
        ));
    }
    let value = match robj.get("value") {
        Some(Value::Number(n)) if n.as_f64().is_some_and(f64::is_finite) => {
            Value::Number(n.clone())
        }
        Some(Value::String(s)) if !s.trim().is_empty() && s.trim().parse::<f64>().is_ok_and(f64::is_finite) => {
            Value::String(s.trim().to_string())
        }
        _ => {
            issues.push(err_diag(
                "INVALID_TYPE",
                format!("{}.value", rpath),
                "`sql_scalar_assert.value` must be a finite number or numeric string.".into(),
                &[],
                None,
                None,
                None,
            ));
            serde_json::json!(0)
        }
    };
    ViewAssertionRule::SqlScalarAssert { sql, op, value }
}

fn parse_assertion_rule(
    raw: Option<&Value>,
    rpath: &str,
    issues: &mut Vec<ViewDiagnostic>,
) -> Option<ViewAssertionRule> {
    let allowed_types = [
        "min_rows",
        "max_null_ratio",
        "unique_keys",
        "sql_scalar_assert",
        "freshness_max_hours",
    ];
    let Some(Value::Object(robj)) = raw else {
        issues.push(err_diag(
            "MISSING_FIELD",
            rpath.to_string(),
            "Assertion requires a `rule` object with `type`.".into(),
            &allowed_types,
            None,
            Some("Example: `{ \"type\": \"min_rows\", \"value\": 1 }`.".into()),
            None,
        ));
        return None;
    };
    let rtype = require_non_empty_str(robj, "type", rpath, issues);
    match rtype.as_str() {
        "min_rows" => {
            check_unknown_fields(robj, rpath, "MinRowsRule", &["type", "value"], issues);
            let value = robj.get("value").and_then(Value::as_u64).map(|v| v as usize).unwrap_or_else(|| {
                issues.push(err_diag("INVALID_TYPE", format!("{}.value", rpath), "`min_rows.value` must be a non-negative integer.".into(), &[], None, None, None));
                0
            });
            Some(ViewAssertionRule::MinRows { value })
        }
        "max_null_ratio" => {
            check_unknown_fields(robj, rpath, "MaxNullRatioRule", &["type", "column", "max_ratio"], issues);
            let column = require_non_empty_str(robj, "column", rpath, issues);
            let max_ratio = match robj.get("max_ratio").and_then(Value::as_f64) {
                Some(v) if (0.0..=1.0).contains(&v) => v,
                _ => {
                    issues.push(err_diag("INVALID_RANGE", format!("{}.max_ratio", rpath), "`max_null_ratio.max_ratio` must be a number in `[0.0, 1.0]`.".into(), &[], None, None, None));
                    0.0
                }
            };
            Some(ViewAssertionRule::MaxNullRatio { column, max_ratio })
        }
        "unique_keys" => Some(parse_unique_keys_rule(robj, rpath, issues)),
        "sql_scalar_assert" => Some(parse_sql_scalar_rule(robj, rpath, issues)),
        "freshness_max_hours" => {
            check_unknown_fields(robj, rpath, "FreshnessMaxHoursRule", &["type", "column", "max_hours"], issues);
            let column = require_non_empty_str(robj, "column", rpath, issues);
            let max_hours = match robj.get("max_hours").and_then(Value::as_f64) {
                Some(v) if v.is_finite() && v > 0.0 => v,
                _ => {
                    issues.push(err_diag("INVALID_RANGE", format!("{}.max_hours", rpath), "`freshness_max_hours.max_hours` must be a positive number.".into(), &[], None, None, None));
                    24.0
                }
            };
            Some(ViewAssertionRule::FreshnessMaxHours { column, max_hours })
        }
        _ => {
            if !rtype.is_empty() {
                let sug = suggest_closest(&rtype, &allowed_types);
                issues.push(err_diag("INVALID_ENUM", format!("{}.type", rpath), format!("Unknown assertion rule type '{}'.", rtype), &allowed_types, sug, None, None));
            }
            None
        }
    }
}
