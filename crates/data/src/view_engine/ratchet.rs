use super::eval::{eval_base_coverage, eval_single_assertion_with_schema};
use crate::sql_guard::extract_reachable_external_sql_tables;
use datafusion::prelude::SessionContext;
use kernel_core::models::split_data_uri_selector;
use kernel_core::view::{
    AssertionSeverity, BaseCoverageSpec, QuerySpec, ViewAssertionRule, ViewAssertionSpec,
    ViewDiagnostic,
};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};

async fn target_schema_columns(
    ctx: &SessionContext,
    target: &str,
    result_cols: &BTreeSet<String>,
) -> Option<BTreeSet<String>> {
    if target == "__result" {
        return Some(result_cols.clone());
    }
    let df = ctx.table(target).await.ok()?;
    Some(
        df.schema()
            .as_arrow()
            .fields()
            .iter()
            .map(|f| f.name().clone())
            .collect(),
    )
}

fn canonical_input_base_uri<'a>(inputs: &'a BTreeMap<String, String>, alias: &str) -> Option<&'a str> {
    inputs.get(alias).map(|uri| split_data_uri_selector(uri).0)
}

fn same_non_regressing_input(
    old_inputs: &BTreeMap<String, String>,
    new_inputs: &BTreeMap<String, String>,
    old_alias: &str,
    new_alias: &str,
) -> bool {
    if old_alias != new_alias {
        return false;
    }
    match (old_inputs.get(old_alias), new_inputs.get(new_alias)) {
        (Some(old_uri), Some(new_uri)) => {
            let (old_base, old_sel) = split_data_uri_selector(old_uri);
            let (new_base, new_sel) = split_data_uri_selector(new_uri);
            old_base == new_base && old_sel.is_non_regressing_transition(&new_sel)
        }
        (None, None) => true,
        _ => false,
    }
}

fn sql_dependencies_intact(
    old_sql: &str,
    new_sql: Option<&str>,
    old_inputs: &BTreeMap<String, String>,
    new_inputs: &BTreeMap<String, String>,
) -> bool {
    let Ok(old_refs) = extract_reachable_external_sql_tables(old_sql) else {
        return false;
    };
    let new_refs = match new_sql {
        Some(sql) => match extract_reachable_external_sql_tables(sql) {
            Ok(refs) => Some(refs),
            Err(_) => return false,
        },
        None => None,
    };
    let old_by_lower: BTreeMap<String, &str> = old_inputs
        .keys()
        .map(|alias| (alias.to_ascii_lowercase(), alias.as_str()))
        .collect();
    for tbl_lower in old_refs {
        let Some(&orig_alias) = old_by_lower.get(&tbl_lower) else {
            continue;
        };
        if let Some(ref nr) = new_refs {
            if !nr.contains(&tbl_lower) {
                return false;
            }
        }
        if !same_non_regressing_input(old_inputs, new_inputs, orig_alias, orig_alias) {
            return false;
        }
    }
    true
}

fn is_non_weakening_base_coverage(
    old_bc: &BaseCoverageSpec,
    new_bc: &BaseCoverageSpec,
    old_inputs: &BTreeMap<String, String>,
    new_inputs: &BTreeMap<String, String>,
) -> bool {
    same_non_regressing_input(old_inputs, new_inputs, &old_bc.input, &new_bc.input)
        && new_bc
            .where_eq
            .iter()
            .all(|(k, v)| old_bc.where_eq.get(k) == Some(v))
}

fn is_non_weakening_rebind(
    old: &ViewAssertionSpec,
    next: &ViewAssertionSpec,
    target_cols: &BTreeSet<String>,
) -> bool {
    if next.severity != AssertionSeverity::Error || old.target != next.target {
        return false;
    }
    // S3_06: Author-controlled `__result` SQL aliases cannot bypass Red-Flip Ban by
    // renaming/dropping a failing output column and rebinding onto a synthetic clean column.
    let allow_missing_col = old.target != "__result";
    let has_col = |c: &str| target_cols.contains(c);
    match (&old.rule, &next.rule) {
        (ViewAssertionRule::MinRows { value: o }, ViewAssertionRule::MinRows { value: n }) => n >= o,
        (
            ViewAssertionRule::MaxNullRatio { column: oc, max_ratio: o },
            ViewAssertionRule::MaxNullRatio { column: nc, max_ratio: n },
        ) => (oc == nc || (allow_missing_col && !has_col(oc))) && n <= o,
        (
            ViewAssertionRule::FreshnessMaxHours { column: oc, max_hours: o },
            ViewAssertionRule::FreshnessMaxHours { column: nc, max_hours: n },
        ) => (oc == nc || (allow_missing_col && !has_col(oc))) && n <= o,
        (
            ViewAssertionRule::UniqueKeys { columns: o },
            ViewAssertionRule::UniqueKeys { columns: n },
        ) => {
            !n.is_empty()
                && n.len() <= o.len()
                && (n.iter().all(|c| o.contains(c))
                    || (allow_missing_col && o.iter().any(|c| !has_col(c))))
        }
        _ => false,
    }
}

fn push_base_coverage_ratchet_diag(
    issues: &mut Vec<ViewDiagnostic>,
    qname: &str,
    message: String,
    fix_hint: &str,
) {
    issues.push(ViewDiagnostic {
        severity: "error".into(),
        code: "ASSERTION_RATCHET_BLOCKED".into(),
        path: format!("$.queries.{}.base_coverage", qname),
        message,
        allowed: Vec::new(),
        available_columns: Vec::new(),
        did_you_mean: None,
        fix_hint: Some(fix_hint.into()),
        example: None,
    });
}

pub(super) struct RedFlipBanCtx<'a> {
    pub(super) qname: &'a str,
    pub(super) old_q: &'a QuerySpec,
    pub(super) new_q: &'a QuerySpec,
    pub(super) old_inputs: &'a BTreeMap<String, String>,
    pub(super) new_inputs: &'a BTreeMap<String, String>,
    pub(super) old_row_key: Option<&'a [String]>,
    pub(super) new_row_key: Option<&'a [String]>,
    pub(super) new_ctx: &'a SessionContext,
    pub(super) new_result_cols: &'a BTreeSet<String>,
    pub(super) new_rows: &'a [Map<String, Value>],
    pub(super) max_eval_rows: usize,
}

async fn check_base_coverage_ratchet(
    ctx: &RedFlipBanCtx<'_>,
    issues: &mut Vec<ViewDiagnostic>,
) {
    let Some(old_bc) = ctx.old_q.base_coverage.as_ref() else {
        return;
    };
    match ctx.new_q.base_coverage.as_ref() {
        None => {
            push_base_coverage_ratchet_diag(
                issues,
                ctx.qname,
                "Cannot remove existing `base_coverage` guard (Red-Flip Ban).".into(),
                "Keep `base_coverage` enabled so SQL filters cannot silently hide failing rows.",
            );
            return;
        }
        Some(new_bc)
            if !is_non_weakening_base_coverage(old_bc, new_bc, ctx.old_inputs, ctx.new_inputs) =>
        {
            let old_uri = canonical_input_base_uri(ctx.old_inputs, &old_bc.input).unwrap_or(&old_bc.input);
            let new_uri = canonical_input_base_uri(ctx.new_inputs, &new_bc.input).unwrap_or(&new_bc.input);
            push_base_coverage_ratchet_diag(
                issues,
                ctx.qname,
                format!(
                    "Cannot weaken or retarget `base_coverage` on query '{}' (Red-Flip Ban: '{}' [{}] -> '{}' [{}]).",
                    ctx.qname, old_bc.input, old_uri, new_bc.input, new_uri
                ),
                "Keep `base_coverage.input` bound to the same canonical asset without regressing version pins, and do not alter `where_eq` filters to exclude rows.",
            );
            return;
        }
        _ => {}
    }
    if ctx.old_row_key != ctx.new_row_key {
        let old_key_still_passes = match ctx.old_row_key {
            Some(old_rk) => eval_base_coverage(
                ctx.new_ctx,
                old_bc,
                old_rk,
                Some(ctx.new_result_cols),
                ctx.new_rows,
                ctx.max_eval_rows,
            )
            .await
            .map(|r| r.passed)
            .unwrap_or(false),
            None => false,
        };
        if !old_key_still_passes {
            push_base_coverage_ratchet_diag(
                issues,
                ctx.qname,
                format!(
                    "Cannot alter bound `data_table.row_key` on query '{}' while failing previous `base_coverage` guard (Red-Flip Ban).",
                    ctx.qname
                ),
                "Keep the bound `data_table.row_key` unchanged or fix the underlying query so all base rows remain covered under the prior `row_key`.",
            );
        }
    }
}

fn assertion_source_intact(
    ctx: &RedFlipBanCtx<'_>,
    old_a: &ViewAssertionSpec,
    new_a: Option<&ViewAssertionSpec>,
) -> bool {
    if old_a.target != "__result"
        && !same_non_regressing_input(ctx.old_inputs, ctx.new_inputs, &old_a.target, &old_a.target)
    {
        return false;
    }
    if let ViewAssertionRule::SqlScalarAssert { sql: old_sql, .. } = &old_a.rule {
        let Ok(old_refs) = extract_reachable_external_sql_tables(old_sql) else {
            return false;
        };
        let new_sql = new_a.and_then(|na| match &na.rule {
            ViewAssertionRule::SqlScalarAssert { sql, .. } => Some(sql.as_str()),
            _ => None,
        });
        if !sql_dependencies_intact(old_sql, new_sql, ctx.old_inputs, ctx.new_inputs) {
            return false;
        }
        if old_refs.iter().any(|r| r.eq_ignore_ascii_case("__result")) {
            if let Some(ns) = new_sql {
                let Ok(new_refs) = extract_reachable_external_sql_tables(ns) else {
                    return false;
                };
                if !new_refs.iter().any(|r| r.eq_ignore_ascii_case("__result")) {
                    return false;
                }
            }
            return sql_dependencies_intact(
                &ctx.old_q.sql,
                Some(&ctx.new_q.sql),
                ctx.old_inputs,
                ctx.new_inputs,
            );
        }
        return true;
    }
    if old_a.target == "__result" {
        return sql_dependencies_intact(
            &ctx.old_q.sql,
            Some(&ctx.new_q.sql),
            ctx.old_inputs,
            ctx.new_inputs,
        );
    }
    true
}

async fn assertion_preserved_or_rebound<'a>(
    ctx: &RedFlipBanCtx<'_>,
    old_a: &'a ViewAssertionSpec,
    matched_new: Option<&ViewAssertionSpec>,
    target_schema_cache: &mut BTreeMap<&'a str, Option<BTreeSet<String>>>,
) -> bool {
    if !assertion_source_intact(ctx, old_a, matched_new) {
        return false;
    }
    let Some(na) = matched_new else {
        return false;
    };
    if (na.severity, &na.target, &na.rule) == (old_a.severity, &old_a.target, &old_a.rule) {
        return true;
    }
    if !target_schema_cache.contains_key(old_a.target.as_str()) {
        let cols = target_schema_columns(ctx.new_ctx, &old_a.target, ctx.new_result_cols).await;
        target_schema_cache.insert(old_a.target.as_str(), cols);
    }
    let can_rebind = target_schema_cache
        .get(old_a.target.as_str())
        .and_then(Option::as_ref)
        .is_some_and(|cols| is_non_weakening_rebind(old_a, na, cols));
    can_rebind
        && eval_single_assertion_with_schema(
            ctx.new_ctx,
            na,
            Some(ctx.new_result_cols),
            ctx.new_rows,
            ctx.max_eval_rows,
        )
        .await
        .map(|r| r.passed)
        .unwrap_or(false)
}

pub(super) async fn check_red_flip_ban(
    ctx: &RedFlipBanCtx<'_>,
    issues: &mut Vec<ViewDiagnostic>,
) {
    check_base_coverage_ratchet(ctx, issues).await;

    let new_by_id: BTreeMap<&str, &ViewAssertionSpec> =
        ctx.new_q.assertions.iter().map(|a| (a.id.as_str(), a)).collect();
    let mut target_schema_cache: BTreeMap<&str, Option<BTreeSet<String>>> = BTreeMap::new();

    for old_a in &ctx.old_q.assertions {
        if old_a.severity != AssertionSeverity::Error {
            continue;
        }
        let matched_new = new_by_id.get(old_a.id.as_str()).copied();
        if assertion_preserved_or_rebound(ctx, old_a, matched_new, &mut target_schema_cache).await {
            continue;
        }
        let old_passes_on_new = assertion_source_intact(ctx, old_a, None)
            && eval_single_assertion_with_schema(
                ctx.new_ctx,
                old_a,
                Some(ctx.new_result_cols),
                ctx.new_rows,
                ctx.max_eval_rows,
            )
            .await
            .map(|r| r.passed)
            .unwrap_or(false);
        if !old_passes_on_new {
            issues.push(ViewDiagnostic {
                severity: "error".into(),
                code: "ASSERTION_RATCHET_BLOCKED".into(),
                path: format!("$.queries.{}.assertions", ctx.qname),
                message: format!(
                    "Red-Flip Ban blocked removing or relaxing failing error assertion '{}' on query '{}'.",
                    old_a.id, ctx.qname
                ),
                allowed: Vec::new(),
                available_columns: Vec::new(),
                did_you_mean: None,
                fix_hint: Some(
                    "Fix the underlying data or SQL calculation so the assertion passes; never delete, pin backward, retarget, or weaken a red assertion.".into(),
                ),
                example: None,
            });
        }
    }
}
