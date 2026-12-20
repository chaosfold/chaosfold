use crate::{arrow_cell_to_json, AnalyticalFormat};
use anyhow::{anyhow, Result};
use chrono::{DateTime, Utc};
use datafusion::arrow::datatypes::{DataType, Schema};
use datafusion::arrow::record_batch::RecordBatch;
use datafusion::catalog::MemTable;
use datafusion::execution::context::SessionConfig;
use datafusion::parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use datafusion::prelude::{CsvReadOptions, JsonReadOptions, ParquetReadOptions, SessionContext};
use datafusion::sql::sqlparser::ast::{
    Query, SelectItem, SetExpr, Statement, TableFactor, TableWithJoins,
};
use datafusion::sql::sqlparser::dialect::GenericDialect;
use datafusion::sql::sqlparser::parser::Parser;
use futures_util::StreamExt;
use kernel_core::view::{
    suggest_closest, AssertionSeverity, BaseCoverageSpec, ChartKind, ChartLayerSpec, ColumnAlign,
    FilterKind, KpiAgg, KpiItemSpec, QuerySpec, SortDir, SortSpec, TableColumnSpec,
    TableFilterSpec, ViewAssertionRule, ViewAssertionSpec, ViewBlock, ViewDiagnostic, ViewMount,
    ViewSpec, ViewTone, ViewValidationReport, DEFAULT_VIEW_DISPLAY_ROWS, MAX_VIEW_BLOCKS,
    MAX_VIEW_QUERIES,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

pub const VIEW_SQL_TIMEOUT_MS: u64 = 5_000;
pub const MAX_VIEW_EVAL_ROWS: usize = 50_000;

#[derive(Debug, Clone)]
pub enum ViewSourceData {
    File {
        path: PathBuf,
        format: AnalyticalFormat,
    },
    ParquetBytes(Vec<u8>),
}

#[derive(Debug, Clone)]
pub struct ViewInputSource {
    pub alias: String,
    pub asset_uri: String,
    pub version: String,
    pub blake3_hash: String,
    pub data: ViewSourceData,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvaluatedAssertion {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub severity: AssertionSeverity,
    pub target: String,
    pub rule_type: String,
    pub passed: bool,
    pub detail: String,
    pub observed: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvaluatedKpi {
    pub label: String,
    pub value: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tone: Option<ViewTone>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuerySnapshot {
    pub columns: Vec<String>,
    pub rows: Vec<Map<String, Value>>,
    pub total_rows: usize,
    pub row_count: usize,
    pub truncated: bool,
    pub assertions: Vec<EvaluatedAssertion>,
    pub passed: bool,
    pub error_failures: usize,
    pub warn_failures: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ViewSnapshot {
    pub uri: String,
    pub title: String,
    pub description: String,
    pub version: i32,
    pub revision: String,
    pub fingerprint: String,
    pub passed: bool,
    pub error_failures: usize,
    pub warn_failures: usize,
    pub input_versions: BTreeMap<String, String>,
    pub spec: ViewSpec,
    pub queries: BTreeMap<String, QuerySnapshot>,
    pub block_kpis: BTreeMap<String, Vec<EvaluatedKpi>>,
    #[serde(default)]
    pub updated_at: String,
    pub generated_at: String,
}

pub fn compute_view_fingerprint(view_revision: &str, sources: &[ViewInputSource]) -> String {
    let mut sorted: Vec<(&str, &str, &str)> = sources
        .iter()
        .map(|s| (s.alias.as_str(), s.version.as_str(), s.blake3_hash.as_str()))
        .collect();
    sorted.sort_unstable();
    let mut hasher = blake3::Hasher::new();
    hasher.update(view_revision.as_bytes());
    for (alias, ver, hash) in sorted {
        hasher.update(b"|");
        hasher.update(alias.as_bytes());
        hasher.update(b":");
        hasher.update(ver.as_bytes());
        hasher.update(b":");
        hasher.update(hash.as_bytes());
    }
    hasher.finalize().to_hex()[..24].to_string()
}

pub fn is_numeric_arrow_type(dt: &DataType) -> bool {
    matches!(
        dt,
        DataType::Int8
            | DataType::Int16
            | DataType::Int32
            | DataType::Int64
            | DataType::UInt8
            | DataType::UInt16
            | DataType::UInt32
            | DataType::UInt64
            | DataType::Float16
            | DataType::Float32
            | DataType::Float64
            | DataType::Decimal128(_, _)
            | DataType::Decimal256(_, _)
    )
}

pub fn is_numeric_type_str(type_str: &str) -> bool {
    let u = type_str.to_ascii_uppercase();
    u.starts_with("INT")
        || u.starts_with("UINT")
        || u.starts_with("FLOAT")
        || u.starts_with("DECIMAL")
        || u.contains("DOUBLE")
}

/// Detect silent column type degradation (`Numeric -> Utf8`) across dataset versions on `chaosfold data put`.
pub fn check_dataset_schema_degradation(prev_schema: &Value, next_schema: &Value) -> Option<String> {
    let prev_fields = prev_schema.get("fields")?.as_array()?;
    let next_fields = next_schema.get("fields")?.as_array()?;
    let mut prev_map = BTreeMap::new();
    for f in prev_fields {
        if let (Some(n), Some(dt)) = (
            f.get("name").and_then(Value::as_str),
            f.get("data_type").and_then(Value::as_str),
        ) {
            prev_map.insert(n, dt);
        }
    }
    for f in next_fields {
        if let (Some(n), Some(next_dt)) = (
            f.get("name").and_then(Value::as_str),
            f.get("data_type").and_then(Value::as_str),
        ) {
            if let Some(&prev_dt) = prev_map.get(n) {
                let next_upper = next_dt.to_ascii_uppercase();
                let degraded_to_str = next_upper.contains("UTF8") || next_upper.contains("STRING");
                if is_numeric_type_str(prev_dt) && degraded_to_str {
                    return Some(format!(
                        "Column '{}' degraded from numeric ({}) to string ({}) — remove non-numeric strings (e.g. 'N/A', 'TBD', currency symbols) before saving.",
                        n, prev_dt, next_dt
                    ));
                }
            }
        }
    }
    None
}

/// Strictly allow only a single `SELECT` / `WITH` query, blocking DDL/DML, `EXPLAIN`,
/// external file-path table names, and external file reader table functions.
pub fn validate_strict_view_query_sql(sql: &str) -> Result<(), String> {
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
    let Statement::Query(q) = &stmts[0] else {
        return Err("Only read-only SELECT / WITH queries are permitted in `chaosfold view` (EXPLAIN and DDL/DML are blocked).".into());
    };
    inspect_query_ast_security(q)
}

fn inspect_query_ast_security(q: &Query) -> Result<(), String> {
    if let Some(with) = &q.with {
        for cte in &with.cte_tables {
            inspect_query_ast_security(&cte.query)?;
        }
    }
    inspect_set_expr_security(&q.body)
}

fn inspect_set_expr_security(expr: &SetExpr) -> Result<(), String> {
    match expr {
        SetExpr::Select(sel) => {
            for twj in &sel.from {
                inspect_table_with_joins_security(twj)?;
            }
            for item in &sel.projection {
                if let SelectItem::UnnamedExpr(e) | SelectItem::ExprWithAlias { expr: e, .. } = item {
                    if expr_contains_forbidden_fn(&e.to_string()) {
                        return Err("External file reader functions (`read_parquet`, `read_csv`, `read_json`) are forbidden in `chaosfold view`.".into());
                    }
                }
            }
            for clause in [sel.selection.as_ref(), sel.having.as_ref()].into_iter().flatten() {
                if expr_contains_forbidden_fn(&clause.to_string()) {
                    return Err("External file reader functions (`read_parquet`, `read_csv`, `read_json`) are forbidden in `chaosfold view`.".into());
                }
            }
            Ok(())
        }
        SetExpr::Query(sub) => inspect_query_ast_security(sub),
        SetExpr::SetOperation { left, right, .. } => {
            inspect_set_expr_security(left)?;
            inspect_set_expr_security(right)
        }
        _ => Err("Unsupported SQL set expression in `chaosfold view`; use standard SELECT.".into()),
    }
}

fn expr_contains_forbidden_fn(raw: &str) -> bool {
    let lower = raw.to_ascii_lowercase();
    lower.contains("read_parquet(") || lower.contains("read_csv(") || lower.contains("read_json(")
}

fn inspect_table_with_joins_security(twj: &TableWithJoins) -> Result<(), String> {
    inspect_table_factor_security(&twj.relation)?;
    for j in &twj.joins {
        inspect_table_factor_security(&j.relation)?;
    }
    Ok(())
}

fn inspect_table_factor_security(tf: &TableFactor) -> Result<(), String> {
    match tf {
        TableFactor::Table { name, args, .. } => {
            let full = name.to_string();
            if args.is_some() || expr_contains_forbidden_fn(&format!("{}(", full)) {
                return Err(format!(
                    "Table functions ('{}') are forbidden in `chaosfold view`; query declared `inputs` aliases only.",
                    full
                ));
            }
            let lower = full.to_ascii_lowercase();
            if full.contains('/')
                || full.contains('\\')
                || lower.contains("information_schema")
                || lower.ends_with(".parquet'")
                || lower.ends_with(".parquet\"")
                || lower.ends_with(".csv'")
            {
                return Err(format!(
                    "Direct file path or system catalog reference '{}' is forbidden; bind datasets via `inputs`.",
                    full
                ));
            }
            Ok(())
        }
        TableFactor::Derived { subquery, .. } => inspect_query_ast_security(subquery),
        TableFactor::NestedJoin { table_with_joins, .. } => {
            inspect_table_with_joins_security(table_with_joins)
        }
        _ => Err("Unsupported SQL FROM clause factor; reference declared `inputs` aliases or subqueries.".into()),
    }
}

async fn build_restricted_view_context(sources: &[ViewInputSource]) -> Result<SessionContext> {
    let cfg = SessionConfig::new().with_information_schema(false);
    let ctx = SessionContext::new_with_config(cfg);
    for src in sources {
        match &src.data {
            ViewSourceData::ParquetBytes(bytes) => {
                let builder = ParquetRecordBatchReaderBuilder::try_new(bytes::Bytes::copy_from_slice(bytes))?;
                let schema = builder.schema().clone();
                let reader = builder.with_batch_size(4096).build()?;
                let mut batches = Vec::new();
                for b in reader {
                    batches.push(b?);
                }
                let mem = MemTable::try_new(schema, vec![batches])?;
                ctx.register_table(&src.alias, Arc::new(mem))?;
            }
            ViewSourceData::File { path, format } => {
                let reg_path = if path.is_dir() {
                    format!("{}/", path.to_string_lossy().trim_end_matches('/'))
                } else {
                    path.to_string_lossy().to_string()
                };
                let file_ext = path
                    .is_file()
                    .then(|| path.extension().and_then(|e| e.to_str()).map(|e| format!(".{}", e)))
                    .flatten();
                match format {
                    AnalyticalFormat::Parquet => {
                        let mut opts = ParquetReadOptions::default();
                        if let Some(ref ext) = file_ext {
                            opts = opts.file_extension(ext);
                        }
                        ctx.register_parquet(&src.alias, &reg_path, opts).await?;
                    }
                    AnalyticalFormat::Csv => {
                        let ext = file_ext.as_deref().unwrap_or(".csv");
                        let opts = CsvReadOptions::new().has_header(true).file_extension(ext);
                        ctx.register_csv(&src.alias, &reg_path, opts).await?;
                    }
                    AnalyticalFormat::Tsv => {
                        let ext = file_ext.as_deref().unwrap_or(".tsv");
                        let opts = CsvReadOptions::new()
                            .has_header(true)
                            .delimiter(b'\t')
                            .file_extension(ext);
                        ctx.register_csv(&src.alias, &reg_path, opts).await?;
                    }
                    AnalyticalFormat::Jsonl => {
                        let ext = file_ext.as_deref().unwrap_or(".jsonl");
                        let opts = JsonReadOptions::default().file_extension(ext);
                        ctx.register_json(&src.alias, &reg_path, opts).await?;
                    }
                    AnalyticalFormat::SqliteTable => {
                        return Err(anyhow!("SqliteTable is not supported in restricted chaosfold view inputs"));
                    }
                }
            }
        }
    }
    Ok(ctx)
}

fn diag_missing_col(path: String, col: &str, query: &str, avail: &[String]) -> ViewDiagnostic {
    let refs: Vec<&str> = avail.iter().map(String::as_str).collect();
    let sug = suggest_closest(col, &refs);
    ViewDiagnostic {
        severity: "error".into(),
        code: "MISSING_SQL_COLUMN".into(),
        path,
        message: format!("Column '{}' not found in query '{}' output schema.", col, query),
        allowed: Vec::new(),
        available_columns: avail.to_vec(),
        did_you_mean: sug.clone(),
        fix_hint: Some(match sug {
            Some(s) => format!("Change column to '{}' or alias it in `queries.{}.sql`.", s, query),
            None => format!("Select '{}' in `queries.{}.sql` or choose from `available_columns`.", col, query),
        }),
        example: None,
    }
}

fn diag_type_mismatch(path: String, col: &str, actual: &DataType, numeric_cols: &[String]) -> ViewDiagnostic {
    ViewDiagnostic {
        severity: "error".into(),
        code: "TYPE_MISMATCH".into(),
        path,
        message: format!(
            "Column '{}' has Arrow type {}, expected numeric (Int/Float/Decimal).",
            col, actual
        ),
        allowed: numeric_cols.to_vec(),
        available_columns: numeric_cols.to_vec(),
        did_you_mean: None,
        fix_hint: Some("Bind numeric aggregations, tone thresholds, or chart y_field to a numeric column.".into()),
        example: None,
    }
}

fn check_col_exists(
    col: &str,
    path: String,
    query: &str,
    avail: &[String],
    types: &BTreeMap<String, DataType>,
    issues: &mut Vec<ViewDiagnostic>,
) {
    if !types.contains_key(col) {
        issues.push(diag_missing_col(path, col, query, avail));
    }
}

fn check_col_numeric(
    col: &str,
    path: String,
    query: &str,
    avail: &[String],
    types: &BTreeMap<String, DataType>,
    nums: &[String],
    issues: &mut Vec<ViewDiagnostic>,
) {
    match types.get(col) {
        None => issues.push(diag_missing_col(path, col, query, avail)),
        Some(dt) if !is_numeric_arrow_type(dt) => {
            issues.push(diag_type_mismatch(path, col, dt, nums));
        }
        _ => {}
    }
}

fn validate_chart_layers_against_schema(
    layers: &[ChartLayerSpec],
    lpath_prefix: &str,
    query: &str,
    avail: &[String],
    types: &BTreeMap<String, DataType>,
    nums: &[String],
    issues: &mut Vec<ViewDiagnostic>,
) {
    for (li, layer) in layers.iter().enumerate() {
        let lp = format!("{}[{}]", lpath_prefix, li);
        for (fname, fopt) in [
            ("y_field", &layer.y_field),
            ("open_field", &layer.open_field),
            ("high_field", &layer.high_field),
            ("low_field", &layer.low_field),
            ("close_field", &layer.close_field),
        ] {
            if let Some(ref col) = fopt {
                check_col_numeric(col, format!("{}.{}", lp, fname), query, avail, types, nums, issues);
            }
        }
        for (fname, fopt) in [
            ("tone_column", &layer.tone_column),
            ("callout_column", &layer.callout_column),
        ] {
            if let Some(ref col) = fopt {
                check_col_exists(col, format!("{}.{}", lp, fname), query, avail, types, issues);
            }
        }
    }
}

fn validate_block_bindings_against_schema(
    spec: &ViewSpec,
    schemas: &BTreeMap<String, Arc<Schema>>,
    issues: &mut Vec<ViewDiagnostic>,
) {
    let schema_meta = |q: &str| -> Option<(Vec<String>, BTreeMap<String, DataType>, Vec<String>)> {
        let sch = schemas.get(q)?;
        let mut names = Vec::with_capacity(sch.fields().len());
        let mut map = BTreeMap::new();
        let mut nums = Vec::new();
        for f in sch.fields() {
            names.push(f.name().clone());
            map.insert(f.name().clone(), f.data_type().clone());
            if is_numeric_arrow_type(f.data_type()) {
                nums.push(f.name().clone());
            }
        }
        Some((names, map, nums))
    };

    for (bidx, block) in spec.blocks.iter().enumerate() {
        let bpath = format!("$.blocks[{}]", bidx);
        match block {
            ViewBlock::AssertionBanner { .. } => {}
            ViewBlock::KpiStrip { query, items, .. } => {
                let Some((avail, types, nums)) = schema_meta(query) else { continue };
                for (i, item) in items.iter().enumerate() {
                    if let Some(ref col) = item.column {
                        let ipath = format!("{}.items[{}].column", bpath, i);
                        match types.get(col) {
                            None => issues.push(diag_missing_col(ipath, col, query, &avail)),
                            Some(dt)
                                if matches!(item.agg, KpiAgg::Sum | KpiAgg::Avg)
                                    && !is_numeric_arrow_type(dt) =>
                            {
                                issues.push(diag_type_mismatch(ipath, col, dt, &nums));
                            }
                            _ => {}
                        }
                    }
                }
            }
            ViewBlock::DataTable {
                query,
                row_key,
                default_sort,
                filters,
                columns,
                ..
            } => {
                let Some((avail, types, nums)) = schema_meta(query) else { continue };
                for rk in row_key {
                    if !types.contains_key(rk) {
                        issues.push(diag_missing_col(format!("{}.row_key", bpath), rk, query, &avail));
                    }
                }
                if let Some(ref sort) = default_sort {
                    if !types.contains_key(&sort.column) {
                        issues.push(diag_missing_col(
                            format!("{}.default_sort.column", bpath),
                            &sort.column,
                            query,
                            &avail,
                        ));
                    }
                }
                for (fi, flt) in filters.iter().enumerate() {
                    if !types.contains_key(&flt.column) {
                        issues.push(diag_missing_col(
                            format!("{}.filters[{}].column", bpath, fi),
                            &flt.column,
                            query,
                            &avail,
                        ));
                    }
                    for (aj, acol) in flt.also_columns.iter().enumerate() {
                        if !types.contains_key(acol) {
                            issues.push(diag_missing_col(
                                format!("{}.filters[{}].also_columns[{}]", bpath, fi, aj),
                                acol,
                                query,
                                &avail,
                            ));
                        }
                    }
                }
                for (ci, col) in columns.iter().enumerate() {
                    validate_table_col_binding(col, &format!("{}.columns[{}]", bpath, ci), query, &avail, &types, &nums, issues);
                }
            }
            ViewBlock::Chart {
                query,
                x_field,
                y_field,
                tone_column,
                group_by,
                group_label_column,
                subtitle_column,
                layers,
                ref_lines_query,
                regions_query,
                sub_pane,
                marginal_y,
                ..
            } => {
                if let Some((avail, types, nums)) = schema_meta(query) {
                    check_col_exists(x_field, format!("{}.x_field", bpath), query, &avail, &types, issues);
                    if let Some(ref yf) = y_field {
                        check_col_numeric(yf, format!("{}.y_field", bpath), query, &avail, &types, &nums, issues);
                    }
                    for (fname, fopt) in [
                        ("tone_column", tone_column),
                        ("group_by", group_by),
                        ("group_label_column", group_label_column),
                        ("subtitle_column", subtitle_column),
                    ] {
                        if let Some(ref col) = fopt {
                            check_col_exists(col, format!("{}.{}", bpath, fname), query, &avail, &types, issues);
                        }
                    }
                    validate_chart_layers_against_schema(
                        layers,
                        &format!("{}.layers", bpath),
                        query,
                        &avail,
                        &types,
                        &nums,
                        issues,
                    );
                    if let Some(ref sp) = sub_pane {
                        validate_chart_layers_against_schema(
                            &sp.layers,
                            &format!("{}.sub_pane.layers", bpath),
                            query,
                            &avail,
                            &types,
                            &nums,
                            issues,
                        );
                    }
                }
                if let Some(ref rq) = ref_lines_query {
                    if let Some((avail, types, nums)) = schema_meta(&rq.query) {
                        check_col_numeric(
                            &rq.value_field,
                            format!("{}.ref_lines_query.value_field", bpath),
                            &rq.query,
                            &avail,
                            &types,
                            &nums,
                            issues,
                        );
                        for (fname, fopt) in [
                            ("label_field", &rq.label_field),
                            ("tone_field", &rq.tone_field),
                            ("style_field", &rq.style_field),
                        ] {
                            if let Some(ref col) = fopt {
                                check_col_exists(
                                    col,
                                    format!("{}.ref_lines_query.{}", bpath, fname),
                                    &rq.query,
                                    &avail,
                                    &types,
                                    issues,
                                );
                            }
                        }
                    }
                }
                if let Some(ref rq) = regions_query {
                    if let Some((avail, types, nums)) = schema_meta(&rq.query) {
                        for (fname, col) in [("y_min_field", &rq.y_min_field), ("y_max_field", &rq.y_max_field)] {
                            check_col_numeric(
                                col,
                                format!("{}.regions_query.{}", bpath, fname),
                                &rq.query,
                                &avail,
                                &types,
                                &nums,
                                issues,
                            );
                        }
                        for (fname, fopt) in [
                            ("x_start_field", &rq.x_start_field),
                            ("x_end_field", &rq.x_end_field),
                            ("label_field", &rq.label_field),
                            ("tone_field", &rq.tone_field),
                        ] {
                            if let Some(ref col) = fopt {
                                check_col_exists(
                                    col,
                                    format!("{}.regions_query.{}", bpath, fname),
                                    &rq.query,
                                    &avail,
                                    &types,
                                    issues,
                                );
                            }
                        }
                    }
                }
                if let Some(ref mq) = marginal_y {
                    if let Some((avail, types, nums)) = schema_meta(&mq.query) {
                        for (fname, col) in [
                            ("y_low_field", &mq.y_low_field),
                            ("y_high_field", &mq.y_high_field),
                            ("value_field", &mq.value_field),
                        ] {
                            check_col_numeric(
                                col,
                                format!("{}.marginal_y.{}", bpath, fname),
                                &mq.query,
                                &avail,
                                &types,
                                &nums,
                                issues,
                            );
                        }
                        for (fname, fopt) in [
                            ("tone_field", &mq.tone_field),
                            ("caption_field", &mq.caption_field),
                        ] {
                            if let Some(ref col) = fopt {
                                check_col_exists(
                                    col,
                                    format!("{}.marginal_y.{}", bpath, fname),
                                    &mq.query,
                                    &avail,
                                    &types,
                                    issues,
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    if let Some(ref drawer) = spec.detail_drawer {
        if let Some((avail, types, _)) = schema_meta(&drawer.query) {
            if !types.contains_key(&drawer.title_column) {
                issues.push(diag_missing_col(
                    "$.detail_drawer.title_column".into(),
                    &drawer.title_column,
                    &drawer.query,
                    &avail,
                ));
            }
            if let Some(ref sub) = drawer.subtitle_column {
                if !types.contains_key(sub) {
                    issues.push(diag_missing_col("$.detail_drawer.subtitle_column".into(), sub, &drawer.query, &avail));
                }
            }
            if let Some(ref rl) = drawer.ref_link {
                if !types.contains_key(&rl.workstream_column) {
                    issues.push(diag_missing_col(
                        "$.detail_drawer.ref_link.workstream_column".into(),
                        &rl.workstream_column,
                        &drawer.query,
                        &avail,
                    ));
                }
                if !types.contains_key(&rl.ref_id_column) {
                    issues.push(diag_missing_col(
                        "$.detail_drawer.ref_link.ref_id_column".into(),
                        &rl.ref_id_column,
                        &drawer.query,
                        &avail,
                    ));
                }
            }
            if let Some(ref mk) = drawer.memory_key_column {
                if !types.contains_key(mk) {
                    issues.push(diag_missing_col("$.detail_drawer.memory_key_column".into(), mk, &drawer.query, &avail));
                }
            }
            for (ai, act) in drawer.actions.iter().enumerate() {
                if let Some(ref w) = act.when {
                    if !types.contains_key(&w.column) {
                        issues.push(diag_missing_col(
                            format!("$.detail_drawer.actions[{}].when.column", ai),
                            &w.column,
                            &drawer.query,
                            &avail,
                        ));
                    }
                }
            }
        }
    }
}

fn validate_table_col_binding(
    col: &TableColumnSpec,
    cpath: &str,
    query: &str,
    avail: &[String],
    types: &BTreeMap<String, DataType>,
    nums: &[String],
    issues: &mut Vec<ViewDiagnostic>,
) {
    let Some(dt) = types.get(&col.key) else {
        issues.push(diag_missing_col(format!("{}.key", cpath), &col.key, query, avail));
        return;
    };
    let needs_num_fmt = col
        .format
        .as_deref()
        .map(|f| f.starts_with("number:") || f.starts_with("percent:"))
        .unwrap_or(false);
    if (needs_num_fmt || col.tone_rule.is_some()) && !is_numeric_arrow_type(dt) {
        issues.push(diag_type_mismatch(format!("{}.key", cpath), &col.key, dt, nums));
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
        uri,
        fallback_title,
        fallback_desc,
        version,
        revision,
        spec,
        sources,
        old_spec_for_ratchet,
        VIEW_SQL_TIMEOUT_MS,
        MAX_VIEW_EVAL_ROWS,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn compile_and_run_view_with_limits(
    uri: &str,
    fallback_title: &str,
    fallback_desc: &str,
    version: i32,
    revision: &str,
    spec: &ViewSpec,
    sources: &[ViewInputSource],
    old_spec_for_ratchet: Option<&ViewSpec>,
    timeout_ms: u64,
    max_eval_rows: usize,
) -> Result<ViewSnapshot, ViewValidationReport> {
    let mut issues = Vec::new();
    for (qname, qspec) in &spec.queries {
        if let Err(msg) = validate_strict_view_query_sql(&qspec.sql) {
            issues.push(ViewDiagnostic {
                severity: "error".into(),
                code: "SQL_SECURITY_REJECTED".into(),
                path: format!("$.queries.{}.sql", qname),
                message: msg,
                allowed: Vec::new(),
                available_columns: Vec::new(),
                did_you_mean: None,
                fix_hint: Some("Use a single read-only SELECT / WITH statement over declared `inputs` aliases.".into()),
                example: None,
            });
        }
    }
    if !issues.is_empty() {
        return Err(ViewValidationReport::from_issues(issues));
    }

    let base_ctx = match build_restricted_view_context(sources).await {
        Ok(c) => c,
        Err(e) => {
            return Err(ViewValidationReport::from_issues(vec![ViewDiagnostic {
                severity: "error".into(),
                code: "INPUT_BIND_FAILED".into(),
                path: "$.inputs".into(),
                message: format!("Failed to mount declared inputs: {}", e),
                allowed: Vec::new(),
                available_columns: Vec::new(),
                did_you_mean: None,
                fix_hint: None,
                example: None,
            }]))
        }
    };

    // Stage 3: Compile LogicalPlans & inspect Arrow output schemas
    let mut schemas = BTreeMap::new();
    for (qname, qspec) in &spec.queries {
        match base_ctx
            .sql_with_options(&qspec.sql, crate::readonly_sql_options())
            .await
        {
            Ok(df) => {
                schemas.insert(qname.clone(), Arc::new(df.schema().as_arrow().clone()));
            }
            Err(e) => {
                issues.push(ViewDiagnostic {
                    severity: "error".into(),
                    code: "SQL_COMPILE_ERROR".into(),
                    path: format!("$.queries.{}.sql", qname),
                    message: format!("DataFusion failed to plan query '{}': {}", qname, e),
                    allowed: Vec::new(),
                    available_columns: Vec::new(),
                    did_you_mean: None,
                    fix_hint: Some("Verify table aliases match `inputs` keys and all referenced columns exist.".into()),
                    example: None,
                });
            }
        }
    }
    validate_block_bindings_against_schema(spec, &schemas, &mut issues);
    if !issues.is_empty() {
        return Err(ViewValidationReport::from_issues(issues));
    }

    // Stage 4 & 5: Bounded execution + `__result` MemTable + invariants + assertions + Ratchet
    let mut query_snapshots = BTreeMap::new();
    let mut all_rows_by_query: BTreeMap<String, Vec<Map<String, Value>>> = BTreeMap::new();

    for (qname, qspec) in &spec.queries {
        let qctx = build_restricted_view_context(sources)
            .await
            .expect("rebuild restricted context");
        let exec_res = tokio::time::timeout(
            Duration::from_millis(timeout_ms),
            collect_query_into_context(&qctx, &qspec.sql, max_eval_rows),
        )
        .await;

        let (columns, full_rows) = match exec_res {
            Err(_) => {
                issues.push(ViewDiagnostic {
                    severity: "error".into(),
                    code: "SQL_TIMEOUT".into(),
                    path: format!("$.queries.{}.sql", qname),
                    message: format!("Query '{}' timed out after {} ms.", qname, timeout_ms),
                    allowed: Vec::new(),
                    available_columns: Vec::new(),
                    did_you_mean: None,
                    fix_hint: Some("Pre-aggregate large inputs in CTEs or filter rows earlier.".into()),
                    example: None,
                });
                continue;
            }
            Ok(Err(msg)) => {
                let code = if msg.contains("MAX_VIEW_EVAL_ROWS") {
                    "QUERY_ROW_CAP_EXCEEDED"
                } else {
                    "SQL_RUNTIME_ERROR"
                };
                issues.push(ViewDiagnostic {
                    severity: "error".into(),
                    code: code.into(),
                    path: format!("$.queries.{}.sql", qname),
                    message: msg,
                    allowed: Vec::new(),
                    available_columns: Vec::new(),
                    did_you_mean: None,
                    fix_hint: Some("Aggregate rows or add filtering to stay within 50,000 evaluated rows.".into()),
                    example: None,
                });
                continue;
            }
            Ok(Ok(pair)) => pair,
        };

        let mut evaluated_assertions = Vec::new();

        // Derived Invariant 1: row_key uniqueness across full untruncated result
        for block in &spec.blocks {
            if let ViewBlock::DataTable { id, query, row_key, .. } = block {
                if query == qname {
                    evaluated_assertions.push(eval_row_key_uniqueness(id, row_key, &full_rows));
                }
            }
        }

        // Derived Invariant 2: base_coverage set conservation against declared input
        if let Some(ref bc) = qspec.base_coverage {
            let rk_opt = spec.blocks.iter().find_map(|b| match b {
                ViewBlock::DataTable { query, row_key, .. } if query == qname => Some(row_key.as_slice()),
                _ => None,
            });
            if let Some(rk) = rk_opt {
                match eval_base_coverage(&qctx, bc, rk, &full_rows).await {
                    Ok(chk) => evaluated_assertions.push(chk),
                    Err(msg) => {
                        issues.push(ViewDiagnostic {
                            severity: "error".into(),
                            code: "BASE_COVERAGE_INVALID".into(),
                            path: format!("$.queries.{}.base_coverage", qname),
                            message: msg,
                            allowed: Vec::new(),
                            available_columns: Vec::new(),
                            did_you_mean: None,
                            fix_hint: None,
                            example: None,
                        });
                    }
                }
            }
        }

        // Declared assertions
        for (aidx, aspec) in qspec.assertions.iter().enumerate() {
            match eval_single_assertion(&qctx, aspec, &full_rows).await {
                Ok(chk) => evaluated_assertions.push(chk),
                Err(msg) => {
                    issues.push(ViewDiagnostic {
                        severity: "error".into(),
                        code: "ASSERTION_INVALID".into(),
                        path: format!("$.queries.{}.assertions[{}]", qname, aidx),
                        message: msg,
                        allowed: Vec::new(),
                        available_columns: columns.clone(),
                        did_you_mean: None,
                        fix_hint: None,
                        example: None,
                    });
                }
            }
        }

        // Red-Flip Ban ratchet when upgrading an existing active View
        if let Some(old_spec) = old_spec_for_ratchet {
            if let Some(old_q) = old_spec.queries.get(qname) {
                check_red_flip_ban(qname, old_q, qspec, &qctx, &full_rows, &mut issues).await;
            }
        }

        let error_failures = evaluated_assertions
            .iter()
            .filter(|a| !a.passed && a.severity == AssertionSeverity::Error)
            .count();
        let warn_failures = evaluated_assertions
            .iter()
            .filter(|a| !a.passed && a.severity == AssertionSeverity::Warn)
            .count();

        let total_rows = full_rows.len();
        let display_rows: Vec<Map<String, Value>> = full_rows
            .iter()
            .take(qspec.max_rows)
            .cloned()
            .collect();
        let row_count = display_rows.len();
        query_snapshots.insert(
            qname.clone(),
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
            },
        );
        all_rows_by_query.insert(qname.clone(), full_rows);
    }

    if let Some(old_spec) = old_spec_for_ratchet {
        for (old_qname, old_q) in &old_spec.queries {
            if !spec.queries.contains_key(old_qname)
                && old_q.assertions.iter().any(|a| a.severity == AssertionSeverity::Error)
            {
                issues.push(ViewDiagnostic {
                    severity: "error".into(),
                    code: "ASSERTION_RATCHET_BLOCKED".into(),
                    path: "$.queries".into(),
                    message: format!(
                        "Cannot delete query '{}' which holds active error-level assertions (Red-Flip Ban).",
                        old_qname
                    ),
                    allowed: Vec::new(),
                    available_columns: Vec::new(),
                    did_you_mean: None,
                    fix_hint: Some("Keep query name intact so existing assertions continue to guard output.".into()),
                    example: None,
                });
            }
        }
    }

    if !issues.is_empty() {
        return Err(ViewValidationReport::from_issues(issues));
    }

    let mut block_kpis = BTreeMap::new();
    for block in &spec.blocks {
        if let ViewBlock::KpiStrip { id, query, items, .. } = block {
            let rows = &all_rows_by_query[query];
            block_kpis.insert(id.clone(), compute_kpis(items, rows));
        }
    }

    let total_err: usize = query_snapshots.values().map(|q| q.error_failures).sum();
    let total_warn: usize = query_snapshots.values().map(|q| q.warn_failures).sum();
    let mut input_versions = BTreeMap::new();
    for s in sources {
        input_versions.insert(s.alias.clone(), s.version.clone());
    }
    let fingerprint = compute_view_fingerprint(revision, sources);

    Ok(ViewSnapshot {
        uri: uri.to_string(),
        title: spec.title.clone().unwrap_or_else(|| fallback_title.to_string()),
        description: spec
            .description
            .clone()
            .unwrap_or_else(|| fallback_desc.to_string()),
        version,
        revision: revision.to_string(),
        fingerprint,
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

fn df_err(e: datafusion::error::DataFusionError) -> String {
    e.to_string()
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

fn eval_row_key_uniqueness(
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

async fn eval_base_coverage(
    ctx: &SessionContext,
    bc: &BaseCoverageSpec,
    row_key: &[String],
    result_rows: &[Map<String, Value>],
) -> Result<EvaluatedAssertion, String> {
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
        format!(
            "base_coverage matched all {} key(s) from '{}'",
            base_keys.len(),
            bc.input
        )
    } else {
        format!(
            "base_coverage mismatch vs '{}': missing={:?}, extra={:?}",
            bc.input, missing, extra
        )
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

fn value_as_f64(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64().filter(|f| f.is_finite()),
        Value::String(s) => s.trim().parse::<f64>().ok().filter(|f| f.is_finite()),
        _ => None,
    }
}

fn compare_op(obs: f64, op: &str, expected: f64) -> bool {
    match op {
        "==" | "=" => (obs - expected).abs() < 1e-9,
        "!=" => (obs - expected).abs() >= 1e-9,
        ">" => obs > expected,
        ">=" => obs >= expected,
        "<" => obs < expected,
        "<=" => obs <= expected,
        _ => false,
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

fn format_scalar_num(n: f64) -> String {
    if n.fract() == 0.0 && n.abs() < 1e15 {
        format!("{:.0}", n)
    } else {
        format!("{}", n)
    }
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
            Ok(EvaluatedAssertion {
                id: aspec.id.clone(),
                label: aspec.label.clone(),
                description: aspec.description.clone(),
                severity: aspec.severity,
                target: aspec.target.clone(),
                rule_type: "min_rows".into(),
                passed: cnt >= *value,
                detail: format!("row_count={} (required >= {})", cnt, value),
                observed: json!(cnt),
            })
        }
        ViewAssertionRule::MaxNullRatio { column, max_ratio } => {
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
            Ok(EvaluatedAssertion {
                id: aspec.id.clone(),
                label: aspec.label.clone(),
                description: aspec.description.clone(),
                severity: aspec.severity,
                target: aspec.target.clone(),
                rule_type: "max_null_ratio".into(),
                passed: ratio <= *max_ratio,
                detail: format!(
                    "column '{}' null_or_nonfinite_ratio={:.4} (max={:.4})",
                    column, ratio, max_ratio
                ),
                observed: json!(ratio),
            })
        }
        ViewAssertionRule::UniqueKeys { columns } => {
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
            Ok(EvaluatedAssertion {
                id: aspec.id.clone(),
                label: aspec.label.clone(),
                description: aspec.description.clone(),
                severity: aspec.severity,
                target: aspec.target.clone(),
                rule_type: "unique_keys".into(),
                passed: dups == 0,
                detail: format!("keys ({}) violations={}", columns.join(", "), dups),
                observed: json!(dups),
            })
        }
        ViewAssertionRule::SqlScalarAssert { sql, op, value } => {
            validate_strict_view_query_sql(sql)?;
            let df = ctx
        .sql_with_options(sql, crate::readonly_sql_options())
        .await
        .map_err(df_err)?;
            let batches = df.collect().await.map_err(df_err)?;
            let obs_opt = batches
                .first()
                .filter(|b| b.num_rows() > 0 && b.num_columns() > 0)
                .map(|b| arrow_cell_to_json(b.column(0), 0))
                .and_then(|v| value_as_f64(&v));
            match obs_opt {
                Some(obs) => {
                    let passed = compare_op(obs, op, *value);
                    Ok(EvaluatedAssertion {
                        id: aspec.id.clone(),
                        label: aspec.label.clone(),
                        description: aspec.description.clone(),
                        severity: aspec.severity,
                        target: aspec.target.clone(),
                        rule_type: "sql_scalar_assert".into(),
                        passed,
                        detail: format!(
                            "observed {} (expected {} {})",
                            format_scalar_num(obs),
                            op,
                            format_scalar_num(*value)
                        ),
                        observed: json!(obs),
                    })
                }
                None => Ok(EvaluatedAssertion {
                    id: aspec.id.clone(),
                    label: aspec.label.clone(),
                    description: aspec.description.clone(),
                    severity: aspec.severity,
                    target: aspec.target.clone(),
                    rule_type: "sql_scalar_assert".into(),
                    passed: false,
                    detail: "scalar query returned NULL or non-numeric value".into(),
                    observed: Value::Null,
                }),
            }
        }
        ViewAssertionRule::FreshnessMaxHours { column, max_hours } => {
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
                    let parsed = match DateTime::parse_from_rfc3339(trimmed) {
                        Ok(dt) => dt.with_timezone(&Utc),
                        Err(_) => {
                            return Err(format!(
                                "Column '{}' value '{}' must be timezone-explicit RFC3339 (e.g. '2026-01-23T15:00:00Z').",
                                column, trimmed
                            ));
                        }
                    };
                    if latest_ts.as_ref().map(|(prev, _)| parsed > *prev).unwrap_or(true) {
                        latest_ts = Some((parsed, trimmed.to_string()));
                    }
                }
            }
            match latest_ts {
                Some((ts, raw_str)) => {
                    let age_hours = (Utc::now() - ts).num_milliseconds() as f64 / 3_600_000.0;
                    let passed = age_hours >= -0.05 && age_hours <= *max_hours;
                    let detail = if age_hours < -0.05 {
                        format!(
                            "column '{}' latest='{}' has future timestamp skew (age_hours={:.2}h < -0.05h)",
                            column, raw_str, age_hours
                        )
                    } else {
                        format!(
                            "column '{}' latest='{}' age_hours={:.2}h (max={:.2}h)",
                            column, raw_str, age_hours, max_hours
                        )
                    };
                    Ok(EvaluatedAssertion {
                        id: aspec.id.clone(),
                        label: aspec.label.clone(),
                        description: aspec.description.clone(),
                        severity: aspec.severity,
                        target: aspec.target.clone(),
                        rule_type: "freshness_max_hours".into(),
                        passed,
                        detail,
                        observed: json!(age_hours),
                    })
                }
                None => Ok(EvaluatedAssertion {
                    id: aspec.id.clone(),
                    label: aspec.label.clone(),
                    description: aspec.description.clone(),
                    severity: aspec.severity,
                    target: aspec.target.clone(),
                    rule_type: "freshness_max_hours".into(),
                    passed: false,
                    detail: format!("column '{}' contains no valid RFC3339 timestamps", column),
                    observed: Value::Null,
                }),
            }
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
            ViewAssertionRule::MaxNullRatio {
                column: oc,
                max_ratio: o,
            },
            ViewAssertionRule::MaxNullRatio {
                column: nc,
                max_ratio: n,
            },
        ) => (oc == nc || !has_col(oc)) && n <= o,
        (
            ViewAssertionRule::FreshnessMaxHours {
                column: oc,
                max_hours: o,
            },
            ViewAssertionRule::FreshnessMaxHours {
                column: nc,
                max_hours: n,
            },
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

async fn check_red_flip_ban(
    qname: &str,
    old_q: &kernel_core::view::QuerySpec,
    new_q: &kernel_core::view::QuerySpec,
    new_ctx: &SessionContext,
    new_rows: &[Map<String, Value>],
    issues: &mut Vec<ViewDiagnostic>,
) {
    // Also prevent dropping base_coverage when it was previously enforced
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

    let new_by_id: BTreeMap<&str, &ViewAssertionSpec> = new_q
        .assertions
        .iter()
        .map(|a| (a.id.as_str(), a))
        .collect();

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
                // Verify the rebound assertion passes on the new output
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

        // Old error assertion was deleted, downgraded to warn, or relaxed: replay it against new output!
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
                    "Fix the underlying data or SQL calculation so the assertion passes; never delete or weaken a red assertion."
                        .into(),
                ),
                example: None,
            });
        }
    }
}

fn compute_kpis(items: &[KpiItemSpec], rows: &[Map<String, Value>]) -> Vec<EvaluatedKpi> {
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let val = match item.agg {
            KpiAgg::Count => json!(rows.len()),
            KpiAgg::CountWhere => {
                let col = item.column.as_deref().unwrap_or("");
                let target = item.eq.as_ref().unwrap_or(&Value::Null);
                let cnt = rows
                    .iter()
                    .filter(|r| r.get(col).unwrap_or(&Value::Null) == target)
                    .count();
                json!(cnt)
            }
            KpiAgg::Sum | KpiAgg::Avg => {
                let col = item.column.as_deref().unwrap_or("");
                let nums: Vec<f64> = rows.iter().filter_map(|r| r.get(col).and_then(value_as_f64)).collect();
                if nums.is_empty() {
                    Value::Null
                } else {
                    let s: f64 = nums.iter().sum();
                    if item.agg == KpiAgg::Sum {
                        json!(s)
                    } else {
                        json!(s / nums.len() as f64)
                    }
                }
            }
            KpiAgg::Min | KpiAgg::Max => {
                let col = item.column.as_deref().unwrap_or("");
                let vals: Vec<&Value> = rows
                    .iter()
                    .filter_map(|r| r.get(col))
                    .filter(|v| !v.is_null())
                    .collect();
                if vals.is_empty() {
                    Value::Null
                } else if vals.iter().all(|v| value_as_f64(v).is_some()) {
                    let mut best = value_as_f64(vals[0]).unwrap();
                    for v in &vals[1..] {
                        let n = value_as_f64(v).unwrap();
                        if item.agg == KpiAgg::Min && n < best {
                            best = n;
                        } else if item.agg == KpiAgg::Max && n > best {
                            best = n;
                        }
                    }
                    json!(best)
                } else {
                    let mut best = vals[0].as_str().unwrap_or("").to_string();
                    for v in &vals[1..] {
                        let s = v.as_str().unwrap_or("");
                        if (item.agg == KpiAgg::Min && s < best.as_str())
                            || (item.agg == KpiAgg::Max && s > best.as_str())
                        {
                            best = s.to_string();
                        }
                    }
                    Value::String(best)
                }
            }
        };
        out.push(EvaluatedKpi {
            label: item.label.clone(),
            value: val,
            format: item.format.clone(),
            tone: item.tone,
        });
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScaffoldCategoryCol {
    pub column: String,
    pub distinct_count: usize,
    pub top_value: String,
}

#[derive(Debug, Clone)]
pub struct ScaffoldParquetMeta {
    pub columns: Vec<(String, String)>,
    pub row_count: usize,
    pub unique_single_col: Option<String>,
    pub pk_is_valid_unique: bool,
    pub category_col: Option<ScaffoldCategoryCol>,
}

#[derive(Debug, Clone)]
pub struct ScaffoldDatasetInput {
    pub uri: String,
    pub name: String,
    pub title: String,
    pub pk_columns: Vec<String>,
    pub columns: Vec<(String, String)>,
    pub row_count: usize,
    pub unique_single_col: Option<String>,
    pub pk_is_valid_unique: bool,
    pub category_col: Option<ScaffoldCategoryCol>,
}

fn is_float_type_str(type_str: &str) -> bool {
    let u = type_str.to_ascii_uppercase();
    u.starts_with("FLOAT") || u.starts_with("DECIMAL") || u.contains("DOUBLE")
}

fn is_temporal_type_str(type_str: &str) -> bool {
    let u = type_str.to_ascii_uppercase();
    u.starts_with("DATE") || u.starts_with("TIMESTAMP")
}

fn is_percent_col_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with("_pct")
        || lower.ends_with("_ratio")
        || lower.ends_with("_rate")
        || matches!(lower.as_str(), "pct" | "ratio" | "rate")
}

fn prettify_label(raw: &str) -> String {
    let mut parts = Vec::new();
    for seg in raw.split(['_', '-', '.']) {
        if seg.is_empty() {
            continue;
        }
        let mut chars = seg.chars();
        let first = chars.next().expect("non-empty segment");
        let mut word = first.to_uppercase().to_string();
        word.push_str(chars.as_str());
        parts.push(word);
    }
    if parts.is_empty() {
        raw.to_string()
    } else {
        parts.join(" ")
    }
}

fn sanitize_view_alias(raw: &str, used: &mut BTreeSet<String>) -> String {
    let mut base: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    base = base.trim_matches('_').to_string();
    if base.is_empty()
        || !base.as_bytes()[0].is_ascii_alphabetic()
        || validate_strict_view_query_sql(&format!("SELECT * FROM {} LIMIT 1", base)).is_err()
    {
        base = format!("d_{}", base);
    }
    base.truncate(28);
    if used.insert(base.clone()) {
        return base;
    }
    let mut idx = 2usize;
    loop {
        let cand = format!("{}_{}", base, idx);
        if used.insert(cand.clone()) {
            return cand;
        }
        idx += 1;
    }
}

fn rows_have_unique_keys(rows: &[Map<String, Value>], cols: &[String]) -> bool {
    let mut seen = BTreeSet::new();
    for row in rows {
        let mut tuple = Vec::with_capacity(cols.len());
        for col in cols {
            match row.get(col) {
                Some(v) if !v.is_null() => tuple.push(v.to_string()),
                _ => return false,
            }
        }
        if !seen.insert(tuple) {
            return false;
        }
    }
    true
}

fn is_semantic_category_col(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "status"
            | "state"
            | "priority"
            | "category"
            | "stage"
            | "severity"
            | "kind"
            | "type"
            | "bucket"
            | "group"
            | "tier"
            | "region"
            | "domain"
            | "service"
            | "env"
            | "action"
    )
}

fn pick_categorical_dimension(
    columns: &[(String, String)],
    rows: &[Map<String, Value>],
) -> Option<ScaffoldCategoryCol> {
    if rows.len() < 2 {
        return None;
    }
    let mut best: Option<((bool, usize), ScaffoldCategoryCol)> = None;
    for (name, dtype) in columns {
        if is_numeric_type_str(dtype)
            || is_temporal_type_str(dtype)
            || dtype.eq_ignore_ascii_case("Boolean")
        {
            continue;
        }
        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        for row in rows {
            if let Some(s) = row
                .get(name)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                *counts.entry(s.to_string()).or_insert(0) += 1;
            }
        }
        let distinct = counts.len();
        let semantic = is_semantic_category_col(name);
        if !(2..=15).contains(&distinct) || (!semantic && distinct >= rows.len()) {
            continue;
        }
        let mut top_value = String::new();
        let mut top_count = 0usize;
        for (k, c) in &counts {
            if *c > top_count {
                top_count = *c;
                top_value = k.clone();
            }
        }
        let score = (semantic, 15usize.saturating_sub(distinct.abs_diff(5)));
        let candidate = ScaffoldCategoryCol {
            column: name.clone(),
            distinct_count: distinct,
            top_value,
        };
        if best.as_ref().is_none_or(|(prev, _)| score > *prev) {
            best = Some((score, candidate));
        }
    }
    best.map(|(_, col)| col)
}

/// Inspect a Parquet dataset payload to extract schema types, row count, safe unique row_key
/// candidates, and low-cardinality categorical dimensions for `chaosfold view scaffold`.
pub fn inspect_parquet_for_scaffold(
    parquet_bytes: &[u8],
    pk_cols: &[String],
) -> Result<ScaffoldParquetMeta> {
    let builder =
        ParquetRecordBatchReaderBuilder::try_new(bytes::Bytes::copy_from_slice(parquet_bytes))?;
    let columns: Vec<(String, String)> = builder
        .schema()
        .fields()
        .iter()
        .map(|f| (f.name().clone(), f.data_type().to_string()))
        .collect();
    let (_, rows) = crate::decode_parquet_rows(parquet_bytes, MAX_VIEW_EVAL_ROWS)?;
    let row_count = rows.len();
    let col_names: BTreeSet<&str> = columns.iter().map(|(c, _)| c.as_str()).collect();
    let pk_is_valid_unique = !pk_cols.is_empty()
        && pk_cols.iter().all(|c| col_names.contains(c.as_str()))
        && rows_have_unique_keys(&rows, pk_cols);

    let unique_single_col = if !pk_is_valid_unique && row_count > 0 {
        columns.iter().find_map(|(name, dtype)| {
            if is_float_type_str(dtype) || dtype.eq_ignore_ascii_case("Boolean") {
                return None;
            }
            let single = [name.clone()];
            rows_have_unique_keys(&rows, &single).then(|| name.clone())
        })
    } else {
        None
    };
    let category_col = pick_categorical_dimension(&columns, &rows);

    Ok(ScaffoldParquetMeta {
        columns,
        row_count,
        unique_single_col,
        pk_is_valid_unique,
        category_col,
    })
}

fn infer_table_column_spec(name: &str, dtype: &str) -> TableColumnSpec {
    let u = dtype.to_ascii_uppercase();
    let (format, align) = if u.starts_with("DATE") {
        (Some("date".to_string()), Some(ColumnAlign::Left))
    } else if u.starts_with("TIMESTAMP") {
        (Some("datetime".to_string()), Some(ColumnAlign::Left))
    } else if u.starts_with("INT") || u.starts_with("UINT") {
        (Some("number:0".to_string()), Some(ColumnAlign::Right))
    } else if is_float_type_str(dtype) {
        let fmt = if is_percent_col_name(name) {
            "percent:2"
        } else {
            "number:2"
        };
        (Some(fmt.to_string()), Some(ColumnAlign::Right))
    } else if u == "BOOLEAN" {
        (Some("badge".to_string()), Some(ColumnAlign::Center))
    } else {
        (None, Some(ColumnAlign::Left))
    };
    TableColumnSpec {
        key: name.to_string(),
        label: prettify_label(name),
        format,
        align,
        tone_rule: None,
        badge_map: BTreeMap::new(),
    }
}

fn pick_scaffold_chart(columns: &[(String, String)]) -> Option<(ChartKind, String, String)> {
    let temporal_x = columns
        .iter()
        .find(|(_, dt)| is_temporal_type_str(dt))
        .map(|(c, _)| (ChartKind::Line, c.clone()));
    let (chart_type, x_field) = match temporal_x {
        Some(pair) => pair,
        None => {
            let cat_x = columns
                .iter()
                .find(|(_, dt)| !is_float_type_str(dt) && !dt.eq_ignore_ascii_case("Boolean"))
                .map(|(c, _)| (ChartKind::Bar, c.clone()))?;
            cat_x
        }
    };
    let y_field = columns
        .iter()
        .find(|(c, dt)| c != &x_field && is_float_type_str(dt))
        .or_else(|| {
            columns
                .iter()
                .find(|(c, dt)| c != &x_field && is_numeric_type_str(dt))
        })
        .map(|(c, _)| c.clone())?;
    Some((chart_type, x_field, y_field))
}

/// Build a domain-agnostic, schema-valid, immediately runnable `ViewSpec` from one or more
/// `chaosfold data` datasets.
pub fn build_scaffold_view_spec(
    datasets: &[ScaffoldDatasetInput],
    mount: ViewMount,
    title_override: Option<&str>,
    desc_override: Option<&str>,
    category_override: Option<&str>,
) -> Result<ViewSpec> {
    if datasets.is_empty() || datasets.len() > MAX_VIEW_QUERIES {
        return Err(anyhow!(
            "`chaosfold view scaffold` requires 1..={} datasets (got {}).",
            MAX_VIEW_QUERIES,
            datasets.len()
        ));
    }

    let mut used_aliases = BTreeSet::new();
    let mut aliased = Vec::with_capacity(datasets.len());
    for ds in datasets {
        if ds.columns.is_empty() {
            return Err(anyhow!("Dataset '{}' has no columns to scaffold.", ds.uri));
        }
        let alias = sanitize_view_alias(&ds.name, &mut used_aliases);
        aliased.push((alias, ds));
    }

    let title = title_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| {
            if aliased.len() == 1 {
                let ds = aliased[0].1;
                if !ds.title.trim().is_empty() && ds.title != ds.name {
                    ds.title.clone()
                } else {
                    prettify_label(&ds.name)
                }
            } else {
                aliased
                    .iter()
                    .take(3)
                    .map(|(_, ds)| prettify_label(&ds.name))
                    .collect::<Vec<_>>()
                    .join(" & ")
            }
        });
    let description = desc_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    let mut inputs = BTreeMap::new();
    let mut queries = BTreeMap::new();
    let mut blocks = Vec::new();
    let mut prepared_tables = Vec::with_capacity(aliased.len());

    // Pass 1: register inputs and base queries so MAX_VIEW_QUERIES budget is exact
    for (alias, ds) in &aliased {
        inputs.insert(alias.clone(), ds.uri.clone());
        let (sql, row_key) = if ds.pk_is_valid_unique {
            (format!("SELECT * FROM {}", alias), ds.pk_columns.clone())
        } else if let Some(ref ucol) = ds.unique_single_col {
            (format!("SELECT * FROM {}", alias), vec![ucol.clone()])
        } else {
            (
                format!(
                    "SELECT ROW_NUMBER() OVER () AS {}, * FROM {}",
                    kernel_core::protocol::VIEW_SYNTHETIC_ROW_ID,
                    alias
                ),
                vec![kernel_core::protocol::VIEW_SYNTHETIC_ROW_ID.to_string()],
            )
        };
        let mut assertions = Vec::new();
        if ds.row_count > 0 {
            assertions.push(ViewAssertionSpec {
                id: format!("{}_non_empty", alias),
                label: Some(format!("{} Non-Empty", prettify_label(&ds.name))),
                description: None,
                severity: AssertionSeverity::Error,
                target: "__result".into(),
                rule: ViewAssertionRule::MinRows { value: 1 },
            });
        }
        queries.insert(
            alias.clone(),
            QuerySpec {
                sql,
                max_rows: DEFAULT_VIEW_DISPLAY_ROWS,
                base_coverage: None,
                assertions,
            },
        );
        let table_cols: Vec<TableColumnSpec> = ds
            .columns
            .iter()
            .map(|(col, dt)| infer_table_column_spec(col, dt))
            .collect();
        prepared_tables.push((alias.clone(), *ds, row_key, table_cols));
    }

    let first_alias = aliased[0].0.clone();
    blocks.push(ViewBlock::AssertionBanner {
        id: "health".into(),
        query: first_alias.clone(),
        title: Some("Data Integrity Checks".into()),
        span: Some(2),
    });

    // Primary KPI Strip (always emitted for visual-first summary across 1..=8 datasets)
    let first_ds = aliased[0].1;
    let mut kpi_items = vec![KpiItemSpec {
        label: "Rows".into(),
        agg: KpiAgg::Count,
        column: None,
        eq: None,
        format: Some("number:0".into()),
        tone: Some(ViewTone::Slate),
    }];
    for ((col, dt), tcol) in first_ds.columns.iter().zip(prepared_tables[0].3.iter()) {
        if kpi_items.len() >= 3 {
            break;
        }
        if !is_numeric_type_str(dt) {
            continue;
        }
        let (agg, prefix) = if is_float_type_str(dt) {
            (KpiAgg::Avg, "Avg")
        } else {
            (KpiAgg::Sum, "Total")
        };
        kpi_items.push(KpiItemSpec {
            label: format!("{} {}", prefix, tcol.label),
            agg,
            column: Some(col.clone()),
            eq: None,
            format: tcol.format.clone(),
            tone: Some(ViewTone::Indigo),
        });
    }
    if kpi_items.len() == 1 {
        if let Some(ref cat) = first_ds.category_col {
            kpi_items.push(KpiItemSpec {
                label: format!("{}: {}", prettify_label(&cat.column), cat.top_value),
                agg: KpiAgg::CountWhere,
                column: Some(cat.column.clone()),
                eq: Some(json!(cat.top_value)),
                format: Some("number:0".into()),
                tone: Some(ViewTone::Indigo),
            });
        }
    }
    blocks.push(ViewBlock::KpiStrip {
        id: format!("{}_kpis", first_alias),
        query: first_alias,
        span: Some(2),
        items: kpi_items,
    });

    // Pass 2: select up to `max_charts` visual-first charts (never shut off at >5 datasets,
    // and auto-generate GROUP BY COUNT(*) hbar charts for pure categorical/status tables!)
    let max_charts = MAX_VIEW_BLOCKS.saturating_sub(2 + aliased.len()).min(3);
    let mut chart_specs: Vec<(String, String, String, ChartKind, String, String)> = Vec::new();
    for (alias, ds) in &aliased {
        if chart_specs.len() >= max_charts {
            break;
        }
        if let Some((chart_type, x_field, y_field)) = pick_scaffold_chart(&ds.columns) {
            chart_specs.push((
                format!("{}_chart", alias),
                alias.clone(),
                format!("{}: {}", prettify_label(&ds.name), prettify_label(&y_field)),
                chart_type,
                x_field,
                y_field,
            ));
        } else if let Some(ref cat) = ds.category_col {
            if queries.len() < MAX_VIEW_QUERIES {
                let dist_q = sanitize_view_alias(&format!("{}_dist", alias), &mut used_aliases);
                let esc_col = cat.column.replace('"', "\"\"");
                queries.insert(
                    dist_q.clone(),
                    QuerySpec {
                        sql: format!(
                            "SELECT COALESCE(CAST(\"{0}\" AS VARCHAR), '(null)') AS \"{0}\", COUNT(*) AS row_count FROM {1} GROUP BY 1 ORDER BY row_count DESC LIMIT 20",
                            esc_col, alias
                        ),
                        max_rows: 20,
                        base_coverage: None,
                        assertions: Vec::new(),
                    },
                );
                chart_specs.push((
                    format!("{}_dist_chart", alias),
                    dist_q,
                    format!("{} by {}", prettify_label(&ds.name), prettify_label(&cat.column)),
                    ChartKind::Hbar,
                    cat.column.clone(),
                    "row_count".into(),
                ));
            }
        }
    }
    let chart_span = if chart_specs.len() >= 2 { Some(1) } else { Some(2) };
    for (id, query, chart_title, chart_type, x_field, y_field) in chart_specs {
        blocks.push(ViewBlock::Chart {
            id,
            query,
            title: Some(chart_title),
            span: chart_span,
            chart_type,
            x_field,
            y_field: Some(y_field),
            tone: Some(ViewTone::Indigo),
            tone_column: None,
            tone_rule: None,
            color_by_sign: false,
            group_by: None,
            group_label_column: None,
            subtitle_column: None,
            layers: Vec::new(),
            ref_lines: Vec::new(),
            ref_lines_query: None,
            regions: Vec::new(),
            regions_query: None,
            sub_pane: None,
            marginal_y: None,
        });
    }

    // Pass 3: emit DataTables (when scaffolding >=3 tables, collapse secondary tables #3+ by default)
    let total_tables = prepared_tables.len();
    for (idx, (alias, ds, row_key, table_cols)) in prepared_tables.into_iter().enumerate() {
        let default_sort = ds
            .columns
            .iter()
            .find(|(_, dt)| is_temporal_type_str(dt))
            .or_else(|| ds.columns.iter().find(|(_, dt)| is_numeric_type_str(dt)))
            .map(|(c, _)| SortSpec {
                column: c.clone(),
                dir: SortDir::Desc,
            });
        let mut filters = Vec::new();
        if let Some(ref cat) = ds.category_col {
            filters.push(TableFilterSpec {
                column: cat.column.clone(),
                kind: FilterKind::Pills,
                label: Some(prettify_label(&cat.column)),
                also_columns: Vec::new(),
            });
        }
        if let Some((c, _)) = ds.columns.iter().find(|(_, dt)| {
            let u = dt.to_ascii_uppercase();
            u.contains("UTF8") || u.contains("STRING")
        }) {
            filters.push(TableFilterSpec {
                column: c.clone(),
                kind: FilterKind::Search,
                label: Some("Search".into()),
                also_columns: Vec::new(),
            });
        }

        blocks.push(ViewBlock::DataTable {
            id: format!("{}_table", alias),
            query: alias,
            title: Some(prettify_label(&ds.name)),
            span: Some(2),
            row_key,
            default_sort,
            default_collapsed: total_tables >= 3 && idx >= 2,
            filters,
            columns: table_cols,
        });
    }

    let category = match category_override.map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => Some(kernel_core::view::normalize_view_category(raw).map_err(|e| anyhow!(e))?),
        None => None,
    };

    Ok(ViewSpec {
        schema_v: 1,
        title: Some(title),
        description,
        category,
        mount,
        inputs,
        params: BTreeMap::new(),
        queries,
        blocks,
        detail_drawer: None,
    })
}
