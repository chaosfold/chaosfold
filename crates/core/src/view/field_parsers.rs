use super::suggest_closest;
use super::types::{ChartLineStyle, ToneRuleSpec, ViewDiagnostic, ViewTone};
use serde_json::{json, Map, Value};

pub(crate) fn err_diag(
    code: &str,
    path: String,
    message: String,
    allowed: &[&str],
    did_you_mean: Option<String>,
    fix_hint: Option<String>,
    example: Option<Value>,
) -> ViewDiagnostic {
    ViewDiagnostic {
        severity: "error".into(),
        code: code.into(),
        path,
        message,
        allowed: allowed.iter().map(|s| (*s).to_string()).collect(),
        available_columns: Vec::new(),
        did_you_mean,
        fix_hint,
        example,
    }
}

pub(crate) fn warn_diag(
    code: &str,
    path: String,
    message: String,
    fix_hint: Option<String>,
) -> ViewDiagnostic {
    ViewDiagnostic {
        severity: "warning".into(),
        code: code.into(),
        path,
        message,
        allowed: Vec::new(),
        available_columns: Vec::new(),
        did_you_mean: None,
        fix_hint,
        example: None,
    }
}

pub(crate) fn check_unknown_fields(
    obj: &Map<String, Value>,
    path: &str,
    context_name: &str,
    allowed: &[&str],
    issues: &mut Vec<ViewDiagnostic>,
) {
    for k in obj.keys() {
        if !allowed.contains(&k.as_str()) {
            let suggestion = suggest_closest(k, allowed);
            let hint = match &suggestion {
                Some(s) => format!("Rename '{}' to '{}', or remove it.", k, s),
                None => format!(
                    "Remove '{}' — allowed fields on {} are: {}.",
                    k,
                    context_name,
                    allowed.join(", ")
                ),
            };
            issues.push(err_diag(
                "UNKNOWN_FIELD",
                format!("{}.{}", path, k),
                format!("Unknown field '{}' on {}.", k, context_name),
                allowed,
                suggestion,
                Some(hint),
                None,
            ));
        }
    }
}

pub(crate) fn parse_tone(
    val: &Value,
    path: &str,
    issues: &mut Vec<ViewDiagnostic>,
) -> Option<ViewTone> {
    let allowed = ["slate", "indigo", "emerald", "amber", "rose"];
    let Some(s) = val.as_str() else {
        issues.push(err_diag(
            "INVALID_TYPE",
            path.to_string(),
            "Expected string tone.".into(),
            &allowed,
            None,
            Some("Use one of: slate, indigo, emerald, amber, rose.".into()),
            None,
        ));
        return None;
    };
    match s {
        "slate" => Some(ViewTone::Slate),
        "indigo" => Some(ViewTone::Indigo),
        "emerald" => Some(ViewTone::Emerald),
        "amber" => Some(ViewTone::Amber),
        "rose" => Some(ViewTone::Rose),
        _ => {
            let sug = suggest_closest(s, &allowed);
            issues.push(err_diag(
                "INVALID_ENUM",
                path.to_string(),
                format!("Invalid tone '{}'.", s),
                &allowed,
                sug,
                Some("Choose a supported Chaosfold design-system tone.".into()),
                None,
            ));
            None
        }
    }
}

pub(crate) fn require_non_empty_str(
    obj: &Map<String, Value>,
    field: &str,
    path: &str,
    issues: &mut Vec<ViewDiagnostic>,
) -> String {
    match obj.get(field) {
        Some(Value::String(s)) if !s.trim().is_empty() => s.trim().to_string(),
        Some(Value::String(_)) => {
            issues.push(err_diag(
                "EMPTY_STRING",
                format!("{}.{}", path, field),
                format!("Field '{}' must not be empty.", field),
                &[],
                None,
                Some(format!("Provide a non-empty string for '{}'.", field)),
                None,
            ));
            String::new()
        }
        Some(_) => {
            issues.push(err_diag(
                "INVALID_TYPE",
                format!("{}.{}", path, field),
                format!("Field '{}' must be a string.", field),
                &[],
                None,
                Some(format!("Pass '{}' as a JSON string.", field)),
                None,
            ));
            String::new()
        }
        None => {
            issues.push(err_diag(
                "MISSING_FIELD",
                format!("{}.{}", path, field),
                format!("Missing required field '{}'.", field),
                &[],
                None,
                Some(format!("Add required string field '{}'.", field)),
                None,
            ));
            String::new()
        }
    }
}

pub(crate) fn opt_string(
    obj: &Map<String, Value>,
    field: &str,
    path: &str,
    issues: &mut Vec<ViewDiagnostic>,
) -> Option<String> {
    match obj.get(field) {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => {
            let t = s.trim();
            (!t.is_empty()).then(|| t.to_string())
        }
        Some(_) => {
            issues.push(err_diag(
                "INVALID_TYPE",
                format!("{}.{}", path, field),
                format!("Optional field '{}' must be a string.", field),
                &[],
                None,
                None,
                None,
            ));
            None
        }
    }
}

pub(crate) fn check_query_ref(
    qref: &str,
    path: &str,
    query_names: &[&str],
    issues: &mut Vec<ViewDiagnostic>,
) {
    if !qref.is_empty() && !query_names.contains(&qref) {
        let sug = suggest_closest(qref, query_names);
        issues.push(err_diag(
            "UNKNOWN_QUERY_REF",
            path.to_string(),
            format!("Referenced query '{}' is not defined in `queries`.", qref),
            query_names,
            sug,
            Some("Reference one of the query keys declared under `queries`.".into()),
            None,
        ));
    }
}

pub(crate) fn opt_span(
    obj: &Map<String, Value>,
    path: &str,
    issues: &mut Vec<ViewDiagnostic>,
) -> Option<u8> {
    match obj.get("span") {
        None | Some(Value::Null) => None,
        Some(Value::Number(n)) if matches!(n.as_u64(), Some(1 | 2)) => {
            Some(n.as_u64().unwrap() as u8)
        }
        Some(_) => {
            issues.push(err_diag(
                "INVALID_RANGE",
                format!("{}.span", path),
                "`span` must be `1` (half-width on desktop) or `2` (full-width).".into(),
                &["1", "2"],
                None,
                None,
                None,
            ));
            None
        }
    }
}

pub(crate) fn opt_bool(
    obj: &Map<String, Value>,
    field: &str,
    path: &str,
    issues: &mut Vec<ViewDiagnostic>,
) -> bool {
    match obj.get(field) {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => {
            issues.push(err_diag(
                "INVALID_TYPE",
                format!("{}.{}", path, field),
                format!("Optional field '{}' must be a boolean.", field),
                &[],
                None,
                None,
                None,
            ));
            false
        }
    }
}

pub(crate) fn opt_tone(
    obj: &Map<String, Value>,
    field: &str,
    path: &str,
    issues: &mut Vec<ViewDiagnostic>,
) -> Option<ViewTone> {
    obj.get(field)
        .filter(|v| !v.is_null())
        .and_then(|v| parse_tone(v, &format!("{}.{}", path, field), issues))
}

pub(crate) fn opt_line_style(
    obj: &Map<String, Value>,
    field: &str,
    path: &str,
    issues: &mut Vec<ViewDiagnostic>,
) -> Option<ChartLineStyle> {
    let allowed = ["solid", "dashed", "dotted"];
    match obj.get(field) {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => match s.as_str() {
            "solid" => Some(ChartLineStyle::Solid),
            "dashed" => Some(ChartLineStyle::Dashed),
            "dotted" => Some(ChartLineStyle::Dotted),
            _ => {
                let sug = suggest_closest(s, &allowed);
                issues.push(err_diag(
                    "INVALID_ENUM",
                    format!("{}.{}", path, field),
                    format!("Invalid line style '{}'.", s),
                    &allowed,
                    sug,
                    None,
                    None,
                ));
                None
            }
        },
        Some(_) => {
            issues.push(err_diag(
                "INVALID_TYPE",
                format!("{}.{}", path, field),
                format!(
                    "Optional field '{}' must be a string ('solid', 'dashed', or 'dotted').",
                    field
                ),
                &allowed,
                None,
                None,
                None,
            ));
            None
        }
    }
}

pub(crate) fn require_finite_f64(
    obj: &Map<String, Value>,
    field: &str,
    path: &str,
    issues: &mut Vec<ViewDiagnostic>,
) -> f64 {
    match obj.get(field).and_then(Value::as_f64) {
        Some(v) if v.is_finite() => v,
        _ => {
            issues.push(err_diag(
                "INVALID_TYPE",
                format!("{}.{}", path, field),
                format!("Field '{}' must be a finite number.", field),
                &[],
                None,
                None,
                None,
            ));
            0.0
        }
    }
}

pub(crate) fn parse_tone_rule(
    obj: &Map<String, Value>,
    cpath: &str,
    issues: &mut Vec<ViewDiagnostic>,
) -> Option<ToneRuleSpec> {
    let raw = obj.get("tone_rule")?;
    if raw.is_null() {
        return None;
    }
    let tpath = format!("{}.tone_rule", cpath);
    let Some(tobj) = raw.as_object() else {
        issues.push(err_diag(
            "INVALID_TYPE",
            tpath,
            "`tone_rule` must be an object.".into(),
            &[],
            None,
            None,
            None,
        ));
        return None;
    };
    check_unknown_fields(tobj, &tpath, "ToneRuleSpec", &["lt", "tone", "gt", "tone_hi"], issues);
    let lt = parse_opt_finite_f64(tobj, "lt", &tpath, issues);
    let gt = parse_opt_finite_f64(tobj, "gt", &tpath, issues);
    if lt.is_none() && gt.is_none() {
        issues.push(err_diag(
            "MISSING_FIELD",
            tpath.clone(),
            "`tone_rule` requires at least `lt` or `gt`.".into(),
            &["lt", "gt"],
            None,
            None,
            Some(json!({ "lt": 0.0, "tone": "emerald", "gt": 0.3, "tone_hi": "rose" })),
        ));
    }
    let tone = opt_tone(tobj, "tone", &tpath, issues);
    let tone_hi = opt_tone(tobj, "tone_hi", &tpath, issues);
    Some(ToneRuleSpec { lt, tone, gt, tone_hi })
}

fn parse_opt_finite_f64(
    obj: &Map<String, Value>,
    field: &str,
    path: &str,
    issues: &mut Vec<ViewDiagnostic>,
) -> Option<f64> {
    match obj.get(field) {
        None | Some(Value::Null) => None,
        Some(v) => match v.as_f64().filter(|n| n.is_finite()) {
            Some(n) => Some(n),
            None => {
                issues.push(err_diag(
                    "INVALID_TYPE",
                    format!("{}.{}", path, field),
                    format!("`{}` must be a finite number.", field),
                    &[],
                    None,
                    None,
                    None,
                ));
                None
            }
        },
    }
}
