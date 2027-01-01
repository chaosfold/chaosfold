use anyhow::{anyhow, Result};
use datafusion::arrow::array::{
    Array, ArrayRef, BooleanArray, Decimal128Array, Decimal256Array, Float16Array, Float32Array,
    Float64Array, Int16Array, Int32Array, Int64Array, Int8Array, LargeStringArray, StringArray,
    StringViewArray, UInt16Array, UInt32Array, UInt64Array, UInt8Array,
};
use datafusion::arrow::datatypes::DataType;
use datafusion::arrow::util::display::{ArrayFormatter, FormatOptions};
use datafusion::sql::sqlparser::ast::{
    visit_relations, Expr, Ident, ObjectName, Query, SetExpr, Statement, TableFactor, Visit,
    Visitor,
};
use datafusion::sql::sqlparser::dialect::GenericDialect;
use datafusion::sql::sqlparser::parser::Parser;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;
use std::ops::ControlFlow;
use std::time::Duration;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AnalyticalFormat {
    Parquet,
    Csv,
    Tsv,
    Jsonl,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnalyticalTableSource {
    pub table_name: String,
    pub asset_id: Option<String>,
    pub asset_uri: Option<String>,
    pub title: String,
    pub format: AnalyticalFormat,
    /// Local file/directory path for Parquet/CSV/TSV/JSONL datasets.
    pub location: String,
    /// "local_fs" | "managed_blob" | "managed_version" | "cloud_cached"
    pub source_kind: String,
    /// Authoritative evaluated publication ID when resolved from a versioned managed dataset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publication_id: Option<String>,
    /// Authoritative evaluated content hash (BLAKE3) for the resolved publication.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_hash: Option<String>,
    /// True when a cloud prefix asset was narrowed via an explicit `asset#subpath` filter.
    #[serde(default)]
    pub narrowed_subpath: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnalyticalQueryResult {
    pub columns: Vec<String>,
    pub rows: Vec<Value>,
    pub row_count: usize,
    pub truncated: bool,
    pub engine: String,
    pub bound_tables: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MaterializedParquetOutput {
    pub parquet_bytes: Vec<u8>,
    pub blake3_hash: String,
    pub row_count: usize,
    pub columns: Vec<String>,
    pub schema_json: Value,
}

/// Strict DataFusion `SQLOptions` blocking DDL, DML, and procedural/COPY statements.
pub fn readonly_sql_options() -> datafusion::prelude::SQLOptions {
    datafusion::prelude::SQLOptions::new()
        .with_allow_ddl(false)
        .with_allow_dml(false)
        .with_allow_statements(false)
}

const FORBIDDEN_READER_FNS: &[&str] = &[
    "read_parquet",
    "read_csv",
    "read_json",
    "parquet_metadata",
    "parquet_scan",
    "csv_scan",
    "json_scan",
];

const FORBIDDEN_CATALOG_SCHEMAS: &[&str] = &["information_schema", "pg_catalog"];

const FORBIDDEN_FILE_EXTS: &[&str] = &[".parquet", ".csv", ".tsv", ".json", ".jsonl", ".ndjson"];

fn object_name_part_clean(part: &datafusion::sql::sqlparser::ast::ObjectNamePart) -> String {
    if let Some(ident) = part.as_ident() {
        return ident.value.clone();
    }
    part.to_string()
        .trim_matches(|c| matches!(c, '"' | '\'' | '`' | '[' | ']'))
        .to_string()
}

fn validate_sandbox_object_name(name: &ObjectName) -> Result<(), String> {
    let full = name.to_string();
    for part in &name.0 {
        let clean = object_name_part_clean(part);
        let lower = clean.to_ascii_lowercase();
        if clean.contains('/') || clean.contains('\\') || lower.contains("://") {
            return Err(format!(
                "Direct file path or URL reference '{}' is forbidden in the read-only SQL sandbox.",
                full
            ));
        }
        if FORBIDDEN_CATALOG_SCHEMAS.contains(&lower.as_str()) {
            return Err(format!(
                "System catalog reference '{}' is forbidden in the read-only SQL sandbox.",
                full
            ));
        }
        if FORBIDDEN_FILE_EXTS.iter().any(|ext| lower.ends_with(ext)) {
            return Err(format!(
                "Direct file path reference '{}' is forbidden in the read-only SQL sandbox.",
                full
            ));
        }
    }
    Ok(())
}

fn validate_strict_set_expr_shape(expr: &SetExpr) -> Result<(), String> {
    match expr {
        SetExpr::Select(_) => Ok(()),
        SetExpr::Query(sub) => validate_strict_set_expr_shape(&sub.body),
        SetExpr::SetOperation { left, right, .. } => {
            validate_strict_set_expr_shape(left)?;
            validate_strict_set_expr_shape(right)
        }
        _ => Err("Unsupported SQL set expression in `chaosfold view`; use standard SELECT.".into()),
    }
}

struct SqlSandboxVisitor {
    strict_select_only: bool,
}

impl Visitor for SqlSandboxVisitor {
    type Break = String;

    fn pre_visit_query(&mut self, query: &Query) -> ControlFlow<String> {
        if self.strict_select_only {
            if let Err(err) = validate_strict_set_expr_shape(&query.body) {
                return ControlFlow::Break(err);
            }
        }
        ControlFlow::Continue(())
    }

    fn pre_visit_table_factor(&mut self, tf: &TableFactor) -> ControlFlow<String> {
        match tf {
            TableFactor::Table { name, args, .. } => {
                if args.is_some() {
                    return ControlFlow::Break(format!(
                        "Table functions ('{}') are forbidden in the read-only SQL sandbox; query declared datasets only.",
                        name
                    ));
                }
                if let Err(err) = validate_sandbox_object_name(name) {
                    return ControlFlow::Break(err);
                }
                ControlFlow::Continue(())
            }
            TableFactor::Derived { .. } | TableFactor::NestedJoin { .. } => {
                ControlFlow::Continue(())
            }
            _ => ControlFlow::Break(
                "Unsupported SQL FROM clause factor; reference declared dataset aliases or subqueries."
                    .into(),
            ),
        }
    }

    fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<String> {
        if let Expr::Function(func) = expr {
            if let Some(last) = func.name.0.last() {
                let tail = object_name_part_clean(last).to_ascii_lowercase();
                if FORBIDDEN_READER_FNS.contains(&tail.as_str()) {
                    return ControlFlow::Break(format!(
                        "External file reader function ('{}') is forbidden in the read-only SQL sandbox.",
                        func.name
                    ));
                }
            }
        }
        ControlFlow::Continue(())
    }
}

fn run_sql_sandbox_visitor(stmt: &Statement, strict_select_only: bool) -> Result<(), String> {
    let mut visitor = SqlSandboxVisitor { strict_select_only };
    match stmt.visit(&mut visitor) {
        ControlFlow::Continue(()) => Ok(()),
        ControlFlow::Break(err) => Err(err),
    }
}

/// Strictly allow only a single `SELECT` / `WITH` query for `chaosfold view`, recursively
/// enforcing SELECT-only set expressions, no UDTFs, no direct file paths, and no system catalogs.
pub fn validate_strict_select_sql(sql: &str) -> Result<(), String> {
    let trimmed = sql.trim();
    if trimmed.is_empty() {
        return Err("SQL query is empty.".into());
    }
    let stmts = Parser::parse_sql(&GenericDialect {}, trimmed)
        .map_err(|e| format!("Invalid SQL syntax: {}", e))?;
    if stmts.len() != 1 {
        return Err(format!(
            "Only a single SELECT query is permitted (got {} statements).",
            stmts.len()
        ));
    }
    if !matches!(&stmts[0], Statement::Query(_)) {
        return Err(
            "Only read-only SELECT / WITH queries are permitted in `chaosfold view` (EXPLAIN and DDL/DML are blocked)."
                .into(),
        );
    }
    run_sql_sandbox_visitor(&stmts[0], true)
}

/// Strictly allow only a single read-only SELECT / WITH / non-ANALYZE EXPLAIN SELECT statement,
/// rejecting UDTFs, direct file paths, system catalogs, and external file reader functions.
pub fn validate_readonly_sql(sql: &str) -> Result<()> {
    let trimmed = sql.trim();
    if trimmed.is_empty() {
        return Err(anyhow!("sql query is empty"));
    }
    let stmts = match Parser::parse_sql(&GenericDialect {}, trimmed) {
        Ok(s) => s,
        Err(e) => return Err(anyhow!("invalid SQL syntax: {}", e)),
    };
    if stmts.len() != 1 {
        return Err(anyhow!(
            "only a single read-only SQL statement is permitted (got {})",
            stmts.len()
        ));
    }
    match &stmts[0] {
        Statement::Query(_) => {}
        Statement::Explain {
            analyze, statement, ..
        } => {
            if *analyze {
                return Err(anyhow!(
                    "read-only SQL sandbox denied EXPLAIN ANALYZE (use EXPLAIN without ANALYZE)"
                ));
            }
            if !matches!(statement.as_ref(), Statement::Query(_)) {
                return Err(anyhow!(
                    "read-only SQL sandbox denied EXPLAIN over non-SELECT statement: {}",
                    statement
                ));
            }
        }
        other => {
            return Err(anyhow!(
                "read-only SQL sandbox denied statement type: {}",
                other
            ));
        }
    }
    run_sql_sandbox_visitor(&stmts[0], false).map_err(|e| anyhow!("{}", e))
}

fn normalize_sql_ident_for_cte(ident: &Ident) -> String {
    if ident.quote_style.is_some() {
        ident.value.clone()
    } else {
        ident.value.to_ascii_lowercase()
    }
}

fn relation_tail_ident_pair(rel: &ObjectName) -> Option<(String, String)> {
    let last = rel.0.last()?;
    if let Some(ident) = last.as_ident() {
        if ident.value.is_empty() {
            return None;
        }
        return Some((
            normalize_sql_ident_for_cte(ident),
            ident.value.to_ascii_lowercase(),
        ));
    }
    let raw = last.to_string();
    let unquoted = raw
        .trim_matches(|c| matches!(c, '"' | '`' | '[' | ']'))
        .to_ascii_lowercase();
    (!unquoted.is_empty()).then(|| (unquoted.clone(), unquoted))
}

struct ExternalTableScopeVisitor<'a> {
    active_ctes: &'a HashSet<String>,
    out: &'a mut HashSet<String>,
    referenced_ctes: Option<&'a mut HashSet<String>>,
    reachable_only: bool,
    nested_query_depth: usize,
}

impl Visitor for ExternalTableScopeVisitor<'_> {
    type Break = ();

    fn pre_visit_query(&mut self, query: &Query) -> ControlFlow<()> {
        if self.nested_query_depth == 0 {
            if self.reachable_only {
                collect_reachable_tables_in_query(
                    query,
                    self.active_ctes,
                    self.out,
                    self.referenced_ctes.as_deref_mut(),
                );
            } else {
                collect_external_tables_in_query(query, self.active_ctes, self.out);
            }
        }
        self.nested_query_depth += 1;
        ControlFlow::Continue(())
    }

    fn post_visit_query(&mut self, _query: &Query) -> ControlFlow<()> {
        self.nested_query_depth = self.nested_query_depth.saturating_sub(1);
        ControlFlow::Continue(())
    }

    fn pre_visit_table_factor(&mut self, tf: &TableFactor) -> ControlFlow<()> {
        if self.nested_query_depth == 0 {
            if let TableFactor::Table {
                name, args: None, ..
            } = tf
            {
                if let Some((cte_lookup, catalog_ident)) = relation_tail_ident_pair(name) {
                    // SQL CTEs are always unqualified and match DataFusion's identifier case rules:
                    // quoted identifiers preserve case (`"Service_Metrics"` != `service_metrics`),
                    // and schema-qualified references (`public.service_metrics`) resolve to physical
                    // tables even when a same-named CTE is in scope.
                    let is_unqualified = name.0.len() == 1;
                    if is_unqualified && self.active_ctes.contains(&cte_lookup) {
                        if let Some(ref mut refs) = self.referenced_ctes {
                            refs.insert(cte_lookup);
                        }
                    } else {
                        self.out.insert(catalog_ident);
                    }
                }
            }
        }
        ControlFlow::Continue(())
    }
}

fn visit_query_body_clauses(q: &Query, visitor: &mut ExternalTableScopeVisitor<'_>) {
    let _ = q.body.visit(visitor);
    let _ = q.order_by.visit(visitor);
    let _ = q.limit_clause.visit(visitor);
    let _ = q.fetch.visit(visitor);
    let _ = q.pipe_operators.visit(visitor);
}

fn collect_external_tables_in_query(
    q: &Query,
    outer_ctes: &HashSet<String>,
    out: &mut HashSet<String>,
) {
    let mut active_ctes = outer_ctes.clone();
    if let Some(with) = &q.with {
        for cte in &with.cte_tables {
            let cte_name = normalize_sql_ident_for_cte(&cte.alias.name);
            if with.recursive {
                active_ctes.insert(cte_name);
                collect_external_tables_in_query(&cte.query, &active_ctes, out);
            } else {
                collect_external_tables_in_query(&cte.query, &active_ctes, out);
                active_ctes.insert(cte_name);
            }
        }
    }
    let mut visitor = ExternalTableScopeVisitor {
        active_ctes: &active_ctes,
        out,
        referenced_ctes: None,
        reachable_only: false,
        nested_query_depth: 0,
    };
    visit_query_body_clauses(q, &mut visitor);
}

fn expand_reachable_ctes(
    with: &datafusion::sql::sqlparser::ast::With,
    local_names: &[String],
    name_to_idx: &std::collections::HashMap<String, usize>,
    outer_ctes: &HashSet<String>,
    body_cte_refs: HashSet<String>,
    out: &mut HashSet<String>,
) -> HashSet<String> {
    let mut visited = vec![false; with.cte_tables.len()];
    let mut queue: Vec<usize> = Vec::new();
    let mut outer_hits = HashSet::new();
    for r in body_cte_refs {
        if let Some(&idx) = name_to_idx.get(&r) {
            if !visited[idx] {
                visited[idx] = true;
                queue.push(idx);
            }
        } else {
            outer_hits.insert(r);
        }
    }
    while let Some(idx) = queue.pop() {
        let mut scope = outer_ctes.clone();
        let bound = if with.recursive { idx + 1 } else { idx };
        for n in &local_names[..bound] {
            scope.insert(n.clone());
        }
        let mut nested_refs = HashSet::new();
        collect_reachable_tables_in_query(
            &with.cte_tables[idx].query,
            &scope,
            out,
            Some(&mut nested_refs),
        );
        for r in nested_refs {
            if let Some(&dep_idx) = name_to_idx.get(&r) {
                if dep_idx < bound && !visited[dep_idx] {
                    visited[dep_idx] = true;
                    queue.push(dep_idx);
                } else if dep_idx >= bound {
                    outer_hits.insert(r);
                }
            } else {
                outer_hits.insert(r);
            }
        }
    }
    outer_hits
}

fn collect_reachable_tables_in_query(
    q: &Query,
    outer_ctes: &HashSet<String>,
    out: &mut HashSet<String>,
    outer_referenced_ctes: Option<&mut HashSet<String>>,
) {
    let Some(with) = &q.with else {
        let mut visitor = ExternalTableScopeVisitor {
            active_ctes: outer_ctes,
            out,
            referenced_ctes: outer_referenced_ctes,
            reachable_only: true,
            nested_query_depth: 0,
        };
        visit_query_body_clauses(q, &mut visitor);
        return;
    };
    let mut local_names = Vec::with_capacity(with.cte_tables.len());
    let mut all_ctes = outer_ctes.clone();
    let mut name_to_idx = std::collections::HashMap::new();
    for (idx, cte) in with.cte_tables.iter().enumerate() {
        let name = normalize_sql_ident_for_cte(&cte.alias.name);
        all_ctes.insert(name.clone());
        name_to_idx.insert(name.clone(), idx);
        local_names.push(name);
    }
    let mut body_cte_refs = HashSet::new();
    {
        let mut visitor = ExternalTableScopeVisitor {
            active_ctes: &all_ctes,
            out,
            referenced_ctes: Some(&mut body_cte_refs),
            reachable_only: true,
            nested_query_depth: 0,
        };
        visit_query_body_clauses(q, &mut visitor);
    }
    let outer_hits = expand_reachable_ctes(
        with,
        &local_names,
        &name_to_idx,
        outer_ctes,
        body_cte_refs,
        out,
    );
    if let Some(outer_refs) = outer_referenced_ctes {
        outer_refs.extend(outer_hits);
    }
}

/// Extract all lowercase external table identifiers referenced by a validated read-only SQL
/// statement in a single AST parse with lexical CTE scoping (ignoring table names inside string
/// literals or comments, and preserving base-table references inside `WITH t AS (SELECT * FROM t)`
/// while excluding shadowed CTE aliases, `P1-01`, `S5_14`).
pub fn extract_external_sql_tables(sql: &str) -> Result<HashSet<String>> {
    let stmts = Parser::parse_sql(&GenericDialect {}, sql.trim())
        .map_err(|e| anyhow!("invalid SQL syntax: {}", e))?;
    let mut tables = HashSet::new();
    let empty_ctes = HashSet::new();
    for stmt in &stmts {
        match stmt {
            Statement::Query(q) => collect_external_tables_in_query(q, &empty_ctes, &mut tables),
            Statement::Explain { statement, .. } => {
                if let Statement::Query(q) = statement.as_ref() {
                    collect_external_tables_in_query(q, &empty_ctes, &mut tables);
                }
            }
            _ => {}
        }
    }
    Ok(tables)
}

/// Extract only external table identifiers **actually reachable** from the main query body
/// (excluding unused/dead CTE definitions so Red-Flip Ban cannot be bypassed with unused CTEs, `S3_05`).
pub fn extract_reachable_external_sql_tables(sql: &str) -> Result<HashSet<String>> {
    let stmts = Parser::parse_sql(&GenericDialect {}, sql.trim())
        .map_err(|e| anyhow!("invalid SQL syntax: {}", e))?;
    let mut tables = HashSet::new();
    let empty_ctes = HashSet::new();
    for stmt in &stmts {
        match stmt {
            Statement::Query(q) => {
                collect_reachable_tables_in_query(q, &empty_ctes, &mut tables, None);
            }
            Statement::Explain { statement, .. } => {
                if let Statement::Query(q) = statement.as_ref() {
                    collect_reachable_tables_in_query(q, &empty_ctes, &mut tables, None);
                }
            }
            _ => {}
        }
    }
    Ok(tables)
}

/// Extract all lowercase table identifiers referenced by a validated read-only SQL statement
/// (including CTE bodies, JOINs, UNIONs, subqueries, and EXPLAIN SELECT).
pub fn extract_referenced_sql_tables(sql: &str) -> Result<HashSet<String>> {
    let stmts = Parser::parse_sql(&GenericDialect {}, sql.trim())
        .map_err(|e| anyhow!("invalid SQL syntax: {}", e))?;
    let mut tables = HashSet::new();
    for stmt in &stmts {
        let _ = visit_relations(stmt, |rel| {
            if let Some(last) = rel.0.last() {
                let raw = last.to_string();
                let unquoted = raw
                    .trim_matches(|c| matches!(c, '"' | '`' | '[' | ']'))
                    .to_ascii_lowercase();
                if !unquoted.is_empty() {
                    tables.insert(unquoted);
                }
            }
            ControlFlow::<()>::Continue(())
        });
    }
    Ok(tables)
}

/// Normalize any title, filename, or URI slug into a deterministic lowercase SQL table identifier.
pub fn sanitize_sql_table_name(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(60));
    let mut last_underscore = true;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            last_underscore = false;
        } else if !last_underscore {
            out.push('_');
            last_underscore = true;
        }
    }
    let trimmed = out.trim_matches('_');
    if trimmed.is_empty() {
        return "asset".to_string();
    }
    let prefixed = if trimmed.as_bytes()[0].is_ascii_digit() {
        format!("t_{}", trimmed)
    } else {
        trimmed.to_string()
    };
    prefixed
        .chars()
        .take(60)
        .collect::<String>()
        .trim_end_matches('_')
        .to_string()
}

/// Infer analytical file format from file path/URL extension or Chaosfold asset kind.
pub fn detect_analytical_format(path_or_url: &str, kind: &str) -> Option<AnalyticalFormat> {
    let lower = path_or_url.trim().to_ascii_lowercase();
    let no_query = lower.split('?').next().unwrap_or(&lower);
    if no_query.ends_with(".parquet") || kind.eq_ignore_ascii_case("parquet_dataset") {
        Some(AnalyticalFormat::Parquet)
    } else if no_query.ends_with(".csv") {
        Some(AnalyticalFormat::Csv)
    } else if no_query.ends_with(".tsv") {
        Some(AnalyticalFormat::Tsv)
    } else if no_query.ends_with(".jsonl") || no_query.ends_with(".ndjson") {
        Some(AnalyticalFormat::Jsonl)
    } else {
        None
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreservedDecimalType {
    Decimal128 { precision: u8, scale: i8 },
    Decimal256 { precision: u8, scale: i8 },
}

pub(crate) fn format_decimal_raw_scaled(raw_str: &str, scale: i32) -> String {
    let (neg, unsigned_raw) = match raw_str.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, raw_str),
    };
    let digits = unsigned_raw.trim_start_matches('0');
    let digits = if digits.is_empty() { "0" } else { digits };
    let sign = if neg && digits != "0" { "-" } else { "" };
    if scale == 0 {
        return format!("{sign}{digits}");
    }
    if scale < 0 {
        if digits == "0" {
            return "0".to_string();
        }
        let zeros = scale.unsigned_abs() as usize;
        return format!("{sign}{digits}{}", "0".repeat(zeros));
    }
    let s = scale as usize;
    if digits.len() <= s {
        format!("{sign}0.{}{digits}", "0".repeat(s - digits.len()))
    } else {
        let split = digits.len() - s;
        format!("{sign}{}.{}", &digits[..split], &digits[split..])
    }
}

pub(crate) fn format_decimal_raw(raw_str: &str, scale: i8) -> String {
    format_decimal_raw_scaled(raw_str, i32::from(scale))
}

fn split_decimal_mantissa_and_exp(s: &str) -> Option<(bool, &str, &str, i32)> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (neg, unsigned) = if let Some(r) = trimmed.strip_prefix('-') {
        (true, r)
    } else if let Some(r) = trimmed.strip_prefix('+') {
        (false, r)
    } else {
        (false, trimmed)
    };
    let (mantissa, exp) = match unsigned.find(['e', 'E']) {
        Some(idx) => {
            let exp_val = unsigned[idx + 1..].parse::<i32>().ok()?;
            if !(-1000..=1000).contains(&exp_val) {
                return None;
            }
            (&unsigned[..idx], exp_val)
        }
        None => (unsigned, 0),
    };
    let (int_part, frac_part) = match mantissa.split_once('.') {
        Some((i, f)) => {
            if f.contains('.') {
                return None;
            }
            (i, f)
        }
        None => (mantissa, ""),
    };
    if (int_part.is_empty() && frac_part.is_empty())
        || !int_part.bytes().all(|b| b.is_ascii_digit())
        || !frac_part.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    Some((neg, int_part, frac_part, exp))
}

/// Normalize any valid decimal string into a canonical exact representation where numerically
/// equal decimals map to the exact same string (`"1.0"` == `"1.00"` -> `"1"`, `"-0.00"` -> `"0"`).
pub fn canonicalize_decimal_str(raw: &str) -> Option<String> {
    let (neg, int_part, frac_part, exp) = split_decimal_mantissa_and_exp(raw)?;
    let mut all_digits = String::with_capacity(int_part.len() + frac_part.len());
    all_digits.push_str(int_part);
    all_digits.push_str(frac_part);
    let trimmed_digits = all_digits.trim_start_matches('0');
    if trimmed_digits.is_empty() {
        return Some("0".to_string());
    }
    let frac_len = i32::try_from(frac_part.len()).ok()?;
    let scale = frac_len.checked_sub(exp)?;
    if !(-2000..=2000).contains(&scale) {
        return None;
    }
    let sign = if neg { "-" } else { "" };
    if scale <= 0 {
        let zeros = scale.unsigned_abs() as usize;
        return Some(format!("{sign}{trimmed_digits}{}", "0".repeat(zeros)));
    }
    let s = scale as usize;
    let mut rendered = if trimmed_digits.len() <= s {
        format!("0.{}{trimmed_digits}", "0".repeat(s - trimmed_digits.len()))
    } else {
        let split = trimmed_digits.len() - s;
        format!("{}.{}", &trimmed_digits[..split], &trimmed_digits[split..])
    };
    while rendered.ends_with('0') {
        rendered.pop();
    }
    if rendered.ends_with('.') {
        rendered.pop();
    }
    Some(format!("{sign}{rendered}"))
}

/// Type-aware canonical equality / key token shared by keyed Parquet diff, `--pk` ledger merge,
/// and post-materialization PK validation. Decimal values compare by exact scaled numeric value
/// (`1.0 == 1.00`), while `Utf8` strings preserve exact lexical equality (`"001" != "1"`).
pub fn canonical_cell_token(val: &Value, is_decimal: bool) -> String {
    if val.is_null() {
        return "N:".to_string();
    }
    if is_decimal {
        let raw_opt = match val {
            Value::String(s) => Some(s.as_str().to_string()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        };
        if let Some(canon) = raw_opt.as_deref().and_then(canonicalize_decimal_str) {
            return format!("D:{canon}");
        }
    }
    match val {
        Value::String(s) => format!("S:{s}"),
        Value::Number(n) => {
            let s = n.to_string();
            let canon = canonicalize_decimal_str(&s).unwrap_or(s);
            format!("D:{canon}")
        }
        Value::Bool(b) => format!("B:{b}"),
        other => format!("J:{}", serde_json::to_string(other).unwrap_or_default()),
    }
}

pub(crate) fn is_decimal_dtype(dtype: &DataType) -> bool {
    matches!(dtype, DataType::Decimal128(_, _) | DataType::Decimal256(_, _))
}

pub(crate) fn arrow_cell_numeric_f64(dtype: &DataType, cell: &Value) -> Option<f64> {
    if let Some(v) = cell.as_f64() {
        return v.is_finite().then_some(v);
    }
    if is_decimal_dtype(dtype) {
        return cell
            .as_str()
            .and_then(|s| s.parse::<f64>().ok())
            .filter(|v| v.is_finite());
    }
    None
}

fn finite_f64_to_json(v: f64) -> Value {
    if v.is_finite() {
        Value::from(v)
    } else {
        Value::Null
    }
}

fn format_fallback_arrow_cell(col: &ArrayRef, row_idx: usize) -> Value {
    let opts = FormatOptions::default().with_timestamp_tz_format(Some("%+"));
    let rendered = ArrayFormatter::try_new(col.as_ref(), &opts)
        .ok()
        .map(|fmt| fmt.value(row_idx).to_string())
        .unwrap_or_default();
    Value::String(rendered)
}

fn arrow_float_cell_value(col: &ArrayRef, row_idx: usize) -> Option<f64> {
    match col.data_type() {
        DataType::Float64 => Some(
            col.as_any()
                .downcast_ref::<Float64Array>()
                .expect("Float64Array")
                .value(row_idx),
        ),
        DataType::Float32 => Some(f64::from(
            col.as_any()
                .downcast_ref::<Float32Array>()
                .expect("Float32Array")
                .value(row_idx),
        )),
        DataType::Float16 => Some(
            col.as_any()
                .downcast_ref::<Float16Array>()
                .expect("Float16Array")
                .value(row_idx)
                .to_f64(),
        ),
        _ => None,
    }
}

fn arrow_non_float_cell_to_json(col: &ArrayRef, row_idx: usize) -> Value {
    match col.data_type() {
        DataType::Int8 => Value::from(col.as_any().downcast_ref::<Int8Array>().expect("Int8Array").value(row_idx)),
        DataType::Int16 => Value::from(col.as_any().downcast_ref::<Int16Array>().expect("Int16Array").value(row_idx)),
        DataType::Int32 => Value::from(col.as_any().downcast_ref::<Int32Array>().expect("Int32Array").value(row_idx)),
        DataType::Int64 => Value::from(col.as_any().downcast_ref::<Int64Array>().expect("Int64Array").value(row_idx)),
        DataType::UInt8 => Value::from(col.as_any().downcast_ref::<UInt8Array>().expect("UInt8Array").value(row_idx)),
        DataType::UInt16 => Value::from(col.as_any().downcast_ref::<UInt16Array>().expect("UInt16Array").value(row_idx)),
        DataType::UInt32 => Value::from(col.as_any().downcast_ref::<UInt32Array>().expect("UInt32Array").value(row_idx)),
        DataType::UInt64 => Value::from(col.as_any().downcast_ref::<UInt64Array>().expect("UInt64Array").value(row_idx)),
        DataType::Decimal128(_, scale) => {
            let raw = col
                .as_any()
                .downcast_ref::<Decimal128Array>()
                .expect("Decimal128Array")
                .value(row_idx);
            Value::String(format_decimal_raw(&raw.to_string(), *scale))
        }
        DataType::Decimal256(_, scale) => {
            let raw = col
                .as_any()
                .downcast_ref::<Decimal256Array>()
                .expect("Decimal256Array")
                .value(row_idx);
            Value::String(format_decimal_raw(&raw.to_string(), *scale))
        }
        DataType::Boolean => Value::from(col.as_any().downcast_ref::<BooleanArray>().expect("BooleanArray").value(row_idx)),
        DataType::Utf8 => Value::String(col.as_any().downcast_ref::<StringArray>().expect("StringArray").value(row_idx).to_string()),
        DataType::LargeUtf8 => Value::String(col.as_any().downcast_ref::<LargeStringArray>().expect("LargeStringArray").value(row_idx).to_string()),
        DataType::Utf8View => Value::String(col.as_any().downcast_ref::<StringViewArray>().expect("StringViewArray").value(row_idx).to_string()),
        _ => format_fallback_arrow_cell(col, row_idx),
    }
}

/// Convert an Arrow scalar cell to JSON for display/query/diff paths (`P2-02` full numeric
/// scalar coverage: `Int8..Int64`, `UInt8..UInt64`, `Float16..Float64`, `Decimal128/256`).
/// Non-finite floats map to `Value::Null` per RFC 8259 JSON display semantics.
pub(crate) fn arrow_cell_to_json(col: &ArrayRef, row_idx: usize) -> Value {
    if col.is_null(row_idx) {
        return Value::Null;
    }
    if let Some(v) = arrow_float_cell_value(col, row_idx) {
        return finite_f64_to_json(v);
    }
    arrow_non_float_cell_to_json(col, row_idx)
}

/// Lossless canonical token for Parquet diff comparisons (`P2-06`): preserves exact integer and
/// decimal representations while keeping SQL `NULL`, `NaN`, `+Infinity`, and `-Infinity` distinct
/// so non-finite float mutations are never folded into `NULL`.
pub(crate) fn arrow_cell_to_diff_token(col: &ArrayRef, row_idx: usize) -> String {
    if col.is_null(row_idx) {
        return "null".to_string();
    }
    if let Some(v) = arrow_float_cell_value(col, row_idx) {
        if v.is_nan() {
            return "float:NaN".to_string();
        }
        if v.is_infinite() {
            return if v.is_sign_positive() {
                "float:+Inf".to_string()
            } else {
                "float:-Inf".to_string()
            };
        }
        let norm = if v == 0.0 { 0.0 } else { v };
        return canonical_cell_token(&Value::from(norm), false);
    }
    let val = arrow_non_float_cell_to_json(col, row_idx);
    canonical_cell_token(&val, is_decimal_dtype(col.data_type()))
}

/// Lossless JSON scalar conversion for persistent `--pk` ledger merges (`P1-06`):
/// fails closed with a field-and-row diagnostic on non-finite floats (`NaN`, `±Inf`) instead of
/// silently rewriting unmodified rows into SQL `NULL`.
pub(crate) fn arrow_cell_to_json_strict(
    col: &ArrayRef,
    col_name: &str,
    row_idx: usize,
    global_row_idx: usize,
) -> std::result::Result<Value, String> {
    if col.is_null(row_idx) {
        return Ok(Value::Null);
    }
    if let Some(v) = arrow_float_cell_value(col, row_idx) {
        if !v.is_finite() {
            return Err(format!(
                "--pk merge cannot losslessly preserve non-finite float value ({v}) in column '{col_name}' at row {global_row_idx}; replace non-finite floats or rewrite the dataset without --pk instead."
            ));
        }
        return Ok(Value::from(v));
    }
    Ok(arrow_non_float_cell_to_json(col, row_idx))
}

/// Execute a future with a strict millisecond timeout.
pub(crate) async fn run_with_timeout<T>(
    timeout_ms: u64,
    label: &str,
    fut: std::pin::Pin<Box<dyn std::future::Future<Output = Result<T>> + Send + '_>>,
) -> Result<T> {
    let timed = async {
        if timeout_ms == 0 {
            std::future::pending::<()>().await;
        }
        fut.await
    };
    match tokio::time::timeout(Duration::from_millis(timeout_ms), timed).await {
        Ok(res) => res,
        Err(_) => Err(anyhow!("{} timed out after {} ms", label, timeout_ms)),
    }
}

#[cfg(test)]
mod decimal_arrow_vector_tests {
    use super::*;
    use datafusion::arrow::array::{Decimal128Array, Decimal256Array};
    use datafusion::arrow::datatypes::i256;
    use std::sync::Arc;

    #[test]
    fn shared_exact_decimal_vectors_verify_arrow_decimal128_256_serialization() {
        let fixture: Value = serde_json::from_str(include_str!(
            "../../../fixtures/exact_decimal_vectors.json"
        ))
        .expect("valid exact decimal fixture");

        for case in fixture["arrow_decimal128_256"]
            .as_array()
            .expect("arrow_decimal128_256")
        {
            let id = case["id"].as_str().unwrap();
            let kind = case["kind"].as_str().unwrap();
            let precision = case["precision"].as_u64().unwrap() as u8;
            let scale = case["scale"].as_i64().unwrap() as i8;
            let raw_int = case["raw_int"].as_str().unwrap();
            let expect = case["expect"].as_str().unwrap();

            let arr: ArrayRef = match kind {
                "decimal128" => {
                    let v: i128 = raw_int.parse().expect("valid i128");
                    Arc::new(
                        Decimal128Array::from(vec![Some(v)])
                            .with_precision_and_scale(precision, scale)
                            .expect("valid decimal128 precision/scale"),
                    )
                }
                "decimal256" => {
                    let v = i256::from_string(raw_int).expect("valid i256");
                    Arc::new(
                        Decimal256Array::from(vec![Some(v)])
                            .with_precision_and_scale(precision, scale)
                            .expect("valid decimal256 precision/scale"),
                    )
                }
                other => panic!("unexpected arrow decimal kind {other}"),
            };

            let got = arrow_cell_to_json(&arr, 0);
            assert_eq!(
                got,
                Value::String(expect.to_string()),
                "arrow_cell_to_json mismatch for {id}"
            );
        }
    }
}
