use super::assertions::{parse_assertions, parse_base_coverage};
use super::blocks::{parse_blocks, parse_detail_drawer};
use super::field_parsers::{check_unknown_fields, err_diag, opt_string, require_non_empty_str};
use super::types::{QuerySpec, ViewDiagnostic, ViewMount, ViewSpec, ViewValidationReport};
use super::{
    is_valid_sql_alias, normalize_view_category, suggest_closest, DEFAULT_VIEW_DISPLAY_ROWS,
    MAX_VIEW_DISPLAY_ROWS, MAX_VIEW_QUERIES, MAX_VIEW_SPEC_BYTES, MAX_VIEW_SQL_CHARS,
};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

/// Parse and validate a raw JSON text into `ViewSpec`, collecting ALL structural errors in a single pass.
pub fn validate_view_spec_str(
    raw_json: &str,
    default_mount: ViewMount,
) -> Result<(ViewSpec, Vec<ViewDiagnostic>), ViewValidationReport> {
    if raw_json.len() > MAX_VIEW_SPEC_BYTES {
        return Err(ViewValidationReport::from_issues(vec![err_diag(
            "SPEC_TOO_LARGE",
            "$".into(),
            format!(
                "ViewSpec JSON exceeds {} bytes (got {} bytes).",
                MAX_VIEW_SPEC_BYTES,
                raw_json.len()
            ),
            &[],
            None,
            Some("Keep ViewSpec declarative; push data into `chaosfold data` Parquet tables.".into()),
            None,
        )]));
    }
    let val: Value = match serde_json::from_str(raw_json) {
        Ok(v) => v,
        Err(e) => {
            return Err(ViewValidationReport::from_issues(vec![err_diag(
                "INVALID_JSON",
                "$".into(),
                format!("Malformed JSON syntax: {}", e),
                &[],
                None,
                Some("Pass valid UTF-8 JSON matching `chaosfold view schema --example`.".into()),
                None,
            )]))
        }
    };
    validate_view_spec_value(&val, default_mount)
}

fn parse_schema_version(root: &Map<String, Value>, issues: &mut Vec<ViewDiagnostic>) -> u32 {
    match root.get("schema_v") {
        Some(Value::Number(n)) if n.as_u64() == Some(1) => 1u32,
        Some(_) => {
            issues.push(err_diag(
                "UNSUPPORTED_SCHEMA_VERSION",
                "$.schema_v".into(),
                "Unsupported `schema_v` (only `1` is supported in V1).".into(),
                &["1"],
                None,
                Some("Set `\"schema_v\": 1`.".into()),
                Some(json!(1)),
            ));
            1u32
        }
        None => {
            issues.push(err_diag(
                "MISSING_FIELD",
                "$.schema_v".into(),
                "Missing required field `schema_v`.".into(),
                &["1"],
                None,
                Some("Add `\"schema_v\": 1` at the root.".into()),
                Some(json!(1)),
            ));
            1u32
        }
    }
}

fn parse_mount(
    root: &Map<String, Value>,
    default_mount: ViewMount,
    issues: &mut Vec<ViewDiagnostic>,
) -> ViewMount {
    match root.get("mount") {
        None | Some(Value::Null) => default_mount,
        Some(Value::String(s)) if s == "nav" => ViewMount::Nav,
        Some(Value::String(s)) if s == "ws" => ViewMount::Ws,
        Some(other) => {
            let allowed = ["nav", "ws"];
            let sug = other.as_str().and_then(|s| suggest_closest(s, &allowed));
            issues.push(err_diag(
                "INVALID_ENUM",
                "$.mount".into(),
                format!("Invalid `mount` value {} (expected 'nav' or 'ws').", other),
                &allowed,
                sug,
                Some("Use `\"nav\"` for top-bar Views or `\"ws\"` for Workstream sub-tab.".into()),
                None,
            ));
            default_mount
        }
    }
}

fn parse_inputs(root: &Map<String, Value>, issues: &mut Vec<ViewDiagnostic>) -> BTreeMap<String, String> {
    let mut inputs = BTreeMap::new();
    match root.get("inputs") {
        Some(Value::Object(map)) if !map.is_empty() => {
            for (alias, uri_val) in map {
                let p = format!("$.inputs.{}", alias);
                if !is_valid_sql_alias(alias) {
                    issues.push(err_diag(
                        "INVALID_INPUT_ALIAS",
                        p.clone(),
                        format!(
                            "Invalid input alias '{}' (must match `[a-zA-Z_][a-zA-Z0-9_]*` and cannot be `__result`).",
                            alias
                        ),
                        &[],
                        None,
                        Some("Use a short SQL table alias such as `t`, `m`, or `deploys`.".into()),
                        None,
                    ));
                }
                match uri_val.as_str().map(str::trim) {
                    Some(u) if !u.is_empty() => {
                        inputs.insert(alias.clone(), u.to_string());
                    }
                    _ => issues.push(err_diag(
                        "INVALID_INPUT_URI",
                        p,
                        format!("Input '{}' must map to a non-empty dataset URI string.", alias),
                        &[],
                        None,
                        Some("Example: `\"t\": \"data://shared/ops/slo_targets\"`.".into()),
                        None,
                    )),
                }
            }
        }
        Some(Value::Object(_)) => issues.push(err_diag(
            "EMPTY_INPUTS",
            "$.inputs".into(),
            "`inputs` must declare at least one dataset alias (`{ \"alias\": \"data://...\" }`).".into(),
            &[],
            None,
            Some("Declare every dataset queried by SQL in `inputs`.".into()),
            Some(json!({ "t": "data://shared/ops/slo_targets" })),
        )),
        _ => issues.push(err_diag(
            "MISSING_FIELD",
            "$.inputs".into(),
            "Missing or invalid `inputs` object.".into(),
            &[],
            None,
            Some("Add `\"inputs\": { \"v\": \"data://shared/<domain>/<table>\" }`.".into()),
            None,
        )),
    }
    inputs
}

fn parse_params(root: &Map<String, Value>, issues: &mut Vec<ViewDiagnostic>) -> BTreeMap<String, Value> {
    let mut params = BTreeMap::new();
    match root.get("params") {
        None | Some(Value::Null) => {}
        Some(Value::Object(m)) if m.is_empty() => {}
        Some(Value::Object(m)) => {
            for (k, v) in m {
                params.insert(k.clone(), v.clone());
            }
            issues.push(err_diag(
                "UNSUPPORTED_V1_PARAMS",
                "$.params".into(),
                "Parameterized queries (`params`) are reserved for V2; leave `params` empty `{}` in V1.".into(),
                &[],
                None,
                Some("Use `data_table.filters` (`pills`, `select`, `search`) for interactive filtering in V1.".into()),
                Some(json!({})),
            ));
        }
        Some(_) => issues.push(err_diag(
            "INVALID_TYPE",
            "$.params".into(),
            "`params` must be a JSON object.".into(),
            &[],
            None,
            Some("Set `\"params\": {}` or omit it.".into()),
            None,
        )),
    }
    params
}

fn parse_single_query(
    qobj: &Map<String, Value>,
    qpath: &str,
    input_aliases: &[&str],
    issues: &mut Vec<ViewDiagnostic>,
) -> QuerySpec {
    check_unknown_fields(qobj, qpath, "QuerySpec", &["sql", "max_rows", "base_coverage", "assertions"], issues);
    let sql = require_non_empty_str(qobj, "sql", qpath, issues);
    if sql.len() > MAX_VIEW_SQL_CHARS {
        issues.push(err_diag("SQL_TOO_LONG", format!("{}.sql", qpath), format!("Query SQL exceeds {} chars.", MAX_VIEW_SQL_CHARS), &[], None, None, None));
    }
    let max_rows = match qobj.get("max_rows") {
        None | Some(Value::Null) => DEFAULT_VIEW_DISPLAY_ROWS,
        Some(Value::Number(n)) => match n.as_u64() {
            Some(v) if (1..=MAX_VIEW_DISPLAY_ROWS as u64).contains(&v) => v as usize,
            _ => {
                issues.push(err_diag(
                    "INVALID_RANGE",
                    format!("{}.max_rows", qpath),
                    format!("`max_rows` must be between 1 and {}.", MAX_VIEW_DISPLAY_ROWS),
                    &[],
                    None,
                    Some(format!("Set `max_rows` between 1 and {} (default {}).", MAX_VIEW_DISPLAY_ROWS, DEFAULT_VIEW_DISPLAY_ROWS)),
                    None,
                ));
                DEFAULT_VIEW_DISPLAY_ROWS
            }
        },
        Some(_) => {
            issues.push(err_diag("INVALID_TYPE", format!("{}.max_rows", qpath), "`max_rows` must be an integer.".into(), &[], None, None, None));
            DEFAULT_VIEW_DISPLAY_ROWS
        }
    };
    QuerySpec {
        sql,
        max_rows,
        base_coverage: parse_base_coverage(qobj, qpath, input_aliases, issues),
        assertions: parse_assertions(qobj, qpath, input_aliases, issues),
    }
}

fn parse_queries(
    root: &Map<String, Value>,
    input_aliases: &[&str],
    issues: &mut Vec<ViewDiagnostic>,
) -> BTreeMap<String, QuerySpec> {
    let mut queries = BTreeMap::new();
    match root.get("queries") {
        Some(Value::Object(qmap)) if !qmap.is_empty() => {
            if qmap.len() > MAX_VIEW_QUERIES {
                issues.push(err_diag(
                    "TOO_MANY_QUERIES",
                    "$.queries".into(),
                    format!("At most {} named queries are allowed in V1 (got {}).", MAX_VIEW_QUERIES, qmap.len()),
                    &[],
                    None,
                    Some(format!("Consolidate related projections into <= {} named queries.", MAX_VIEW_QUERIES)),
                    None,
                ));
            }
            for (qname, qval) in qmap {
                let qpath = format!("$.queries.{}", qname);
                if !is_valid_sql_alias(qname) {
                    issues.push(err_diag("INVALID_QUERY_NAME", qpath.clone(), format!("Invalid query name '{}'.", qname), &[], None, Some("Use an identifier like `main` or `summary`.".into()), None));
                }
                let Some(qobj) = qval.as_object() else {
                    issues.push(err_diag("INVALID_TYPE", qpath, "Query entry must be a JSON object.".into(), &[], None, None, None));
                    continue;
                };
                queries.insert(qname.clone(), parse_single_query(qobj, &qpath, input_aliases, issues));
            }
        }
        Some(Value::Object(_)) => issues.push(err_diag("EMPTY_QUERIES", "$.queries".into(), "`queries` must define at least one named query (e.g. `main`).".into(), &[], None, None, None)),
        _ => issues.push(err_diag("MISSING_FIELD", "$.queries".into(), "Missing or invalid `queries` object.".into(), &[], None, Some("Add `\"queries\": { \"main\": { \"sql\": \"SELECT ...\" } }`.".into()), None)),
    }
    queries
}

pub fn validate_view_spec_value(
    val: &Value,
    default_mount: ViewMount,
) -> Result<(ViewSpec, Vec<ViewDiagnostic>), ViewValidationReport> {
    let mut issues = Vec::new();
    let Some(root) = val.as_object() else {
        return Err(ViewValidationReport::from_issues(vec![err_diag(
            "INVALID_TYPE",
            "$".into(),
            "ViewSpec root must be a JSON object.".into(),
            &[],
            None,
            Some("Run `chaosfold view schema --example` for a valid root object.".into()),
            None,
        )]));
    };

    check_unknown_fields(
        root,
        "$",
        "ViewSpec",
        &["schema_v", "title", "description", "category", "mount", "inputs", "params", "queries", "blocks", "detail_drawer"],
        &mut issues,
    );
    let schema_v = parse_schema_version(root, &mut issues);
    let title = opt_string(root, "title", "$", &mut issues);
    let description = opt_string(root, "description", "$", &mut issues);
    let category = opt_string(root, "category", "$", &mut issues).and_then(|raw_cat| {
        match normalize_view_category(&raw_cat) {
            Ok(norm) => Some(norm),
            Err(msg) => {
                issues.push(err_diag("INVALID_CATEGORY", "$.category".into(), msg, &[], None, Some("Use a 1..=4 level slash-separated category path like `\"Engineering/Benchmarks\"`.".into()), None));
                None
            }
        }
    });
    let mount = parse_mount(root, default_mount, &mut issues);
    let inputs = parse_inputs(root, &mut issues);
    let params = parse_params(root, &mut issues);
    let input_aliases: Vec<&str> = inputs.keys().map(String::as_str).collect();
    let queries = parse_queries(root, &input_aliases, &mut issues);
    let query_names: Vec<&str> = queries.keys().map(String::as_str).collect();
    let blocks = parse_blocks(root, &query_names, &mut issues);
    let detail_drawer = parse_detail_drawer(root, &query_names, &mut issues);

    let report = ViewValidationReport::from_issues(issues);
    if !report.ok {
        return Err(report);
    }
    Ok((
        ViewSpec {
            schema_v,
            title,
            description,
            category,
            mount,
            inputs,
            params,
            queries,
            blocks,
            detail_drawer,
        },
        report.warnings,
    ))
}
