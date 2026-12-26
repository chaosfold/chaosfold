use anyhow::{anyhow, Result};
use datafusion::arrow::array::{
    Array, ArrayRef, BooleanArray, Decimal128Array, Decimal256Array, Float16Array, Float32Array,
    Float64Array, Int16Array, Int32Array, Int64Array, Int8Array, LargeStringArray, StringArray,
    StringViewArray, UInt16Array, UInt32Array, UInt64Array, UInt8Array,
};
use datafusion::arrow::datatypes::DataType;
use datafusion::arrow::util::display::{ArrayFormatter, FormatOptions};
use datafusion::sql::sqlparser::ast::{visit_relations, Statement};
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

/// Strictly allow only a single read-only SELECT / WITH / non-ANALYZE EXPLAIN SELECT statement.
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
        Statement::Query(_) => Ok(()),
        Statement::Explain {
            analyze, statement, ..
        } => {
            if *analyze {
                return Err(anyhow!(
                    "read-only SQL sandbox denied EXPLAIN ANALYZE (use EXPLAIN without ANALYZE)"
                ));
            }
            if matches!(statement.as_ref(), Statement::Query(_)) {
                Ok(())
            } else {
                Err(anyhow!(
                    "read-only SQL sandbox denied EXPLAIN over non-SELECT statement: {}",
                    statement
                ))
            }
        }
        other => Err(anyhow!(
            "read-only SQL sandbox denied statement type: {}",
            other
        )),
    }
}

/// Collect all lowercase CTE alias names declared inside a SQL statement so external table
/// extraction can distinguish real referenced tables from local `WITH` CTE aliases.
fn collect_cte_names_from_query(
    q: &datafusion::sql::sqlparser::ast::Query,
    out: &mut HashSet<String>,
) {
    if let Some(with) = &q.with {
        for cte in &with.cte_tables {
            out.insert(cte.alias.name.value.to_ascii_lowercase());
            collect_cte_names_from_query(&cte.query, out);
        }
    }
    if let datafusion::sql::sqlparser::ast::SetExpr::Query(inner) = q.body.as_ref() {
        collect_cte_names_from_query(inner, out);
    }
}

/// Extract all lowercase external table identifiers referenced by a validated read-only SQL
/// statement, excluding locally declared `WITH` CTE aliases (`P1-01`).
pub fn extract_external_sql_tables(sql: &str) -> Result<HashSet<String>> {
    let stmts = Parser::parse_sql(&GenericDialect {}, sql.trim())
        .map_err(|e| anyhow!("invalid SQL syntax: {}", e))?;
    let mut ctes = HashSet::new();
    for stmt in &stmts {
        match stmt {
            Statement::Query(q) => collect_cte_names_from_query(q, &mut ctes),
            Statement::Explain { statement, .. } => {
                if let Statement::Query(q) = statement.as_ref() {
                    collect_cte_names_from_query(q, &mut ctes);
                }
            }
            _ => {}
        }
    }
    let mut tables = extract_referenced_sql_tables(sql)?;
    tables.retain(|t| !ctes.contains(t));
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

fn format_decimal_raw(raw_str: &str, scale: i8) -> String {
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
        let zeros = (-i32::from(scale)) as usize;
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
            if exp_val.abs() > 1000 {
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
    let scale = (frac_part.len() as i32) - exp;
    let sign = if neg { "-" } else { "" };
    if scale <= 0 {
        let zeros = (-scale) as usize;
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
