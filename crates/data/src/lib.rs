pub mod assertions;
pub mod view_engine;

use anyhow::{anyhow, Result};
use datafusion::arrow::array::{
    Array, ArrayRef, BooleanArray, Decimal128Array, Float32Array, Float64Array, Float64Builder,
    Int32Array, Int64Array, Int64Builder, LargeStringArray, StringArray, StringBuilder,
    StringViewArray, UInt64Array,
};
use datafusion::arrow::datatypes::{DataType, Field, Schema};
use datafusion::arrow::record_batch::RecordBatch;
use datafusion::arrow::util::display::{ArrayFormatter, FormatOptions};
use datafusion::catalog::MemTable;
use datafusion::parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use datafusion::parquet::arrow::ArrowWriter;
use datafusion::parquet::basic::Compression;
use datafusion::parquet::file::properties::WriterProperties;
use datafusion::prelude::*;
use datafusion::sql::sqlparser::ast::Statement;
use datafusion::sql::sqlparser::dialect::GenericDialect;
use datafusion::sql::sqlparser::parser::Parser;
use futures_util::StreamExt;
use kernel_store::tables_db::TablesDb;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AnalyticalFormat {
    SqliteTable,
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
    /// Local file/directory path for Parquet/CSV/TSV/JSONL, or SQLite table name for SqliteTable.
    pub location: String,
    /// "tables_db" | "local_fs" | "cloud_cached"
    pub source_kind: String,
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
    prefixed.chars().take(60).collect::<String>().trim_end_matches('_').to_string()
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

async fn build_session_context(
    tables_db: &TablesDb,
    sources: &[AnalyticalTableSource],
) -> Result<(SessionContext, Vec<String>)> {
    let ctx = SessionContext::new();
    let mut bound = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    // 1. Bind explicit Parquet / CSV / TSV / JSONL sources first so reserved outputs like
    //    `crystallized_output` can never be shadowed by an unrelated SQLite table in tables.db.
    for src in sources {
        if seen.contains(&src.table_name) {
            continue;
        }
        let loc_path = Path::new(&src.location);
        let reg_path = if loc_path.is_dir() && !src.location.ends_with('/') {
            format!("{}/", src.location)
        } else {
            src.location.clone()
        };
        let file_ext = if loc_path.is_file() {
            loc_path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| format!(".{}", e))
        } else {
            None
        };
        match src.format {
            AnalyticalFormat::SqliteTable => continue,
            _ if !loc_path.exists() => continue,
            AnalyticalFormat::Parquet => {
                let mut opts = ParquetReadOptions::default();
                if let Some(ref ext) = file_ext {
                    opts = opts.file_extension(ext);
                }
                ctx.register_parquet(&src.table_name, &reg_path, opts).await?;
            }
            AnalyticalFormat::Csv => {
                let mut opts = CsvReadOptions::new().has_header(true);
                if let Some(ref ext) = file_ext {
                    opts = opts.file_extension(ext);
                }
                ctx.register_csv(&src.table_name, &reg_path, opts).await?;
            }
            AnalyticalFormat::Tsv => {
                let ext = file_ext.as_deref().unwrap_or(".tsv");
                let opts = CsvReadOptions::new()
                    .has_header(true)
                    .delimiter(b'\t')
                    .file_extension(ext);
                ctx.register_csv(&src.table_name, &reg_path, opts).await?;
            }
            AnalyticalFormat::Jsonl => {
                let ext = file_ext.as_deref().unwrap_or(".jsonl");
                let opts = JsonReadOptions::default().file_extension(ext);
                ctx.register_json(&src.table_name, &reg_path, opts).await?;
            }
        }
        seen.insert(src.table_name.clone());
        bound.push(src.table_name.clone());
    }

    // 2. Bind crystallized SQLite tables from tables.db as Arrow MemTables (unless explicitly shadowed)
    for tbl in tables_db.list_tables()? {
        if seen.contains(&tbl.name) {
            continue;
        }
        let snap = tables_db.export_table_snapshot(&tbl.name)?;
        let (schema, batch_opt) = snapshot_to_record_batch(&snap)?;
        let partitions = match batch_opt {
            Some(batch) => vec![vec![batch]],
            None => vec![vec![]],
        };
        let mem = MemTable::try_new(schema, partitions)?;
        ctx.register_table(&tbl.name, Arc::new(mem))?;
        seen.insert(tbl.name.clone());
        bound.push(tbl.name);
    }

    bound.sort();
    Ok((ctx, bound))
}

fn snapshot_to_record_batch(snapshot: &Value) -> Result<(Arc<Schema>, Option<RecordBatch>)> {
    let Some(cols) = snapshot.get("columns").and_then(Value::as_array) else {
        return Err(anyhow!("table snapshot missing columns"));
    };
    let Some(rows) = snapshot.get("rows").and_then(Value::as_array) else {
        return Err(anyhow!("table snapshot missing rows"));
    };

    let mut col_specs = Vec::with_capacity(cols.len());
    for c in cols {
        let name = c
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("col")
            .to_string();
        let raw_type = c
            .get("col_type")
            .and_then(|v| v.as_str())
            .unwrap_or("TEXT")
            .to_ascii_uppercase();
        let declared = if raw_type.contains("INT") {
            DataType::Int64
        } else if raw_type.contains("REAL") || raw_type.contains("FLOA") || raw_type.contains("DOUB")
        {
            DataType::Float64
        } else {
            DataType::Utf8
        };
        let dtype = promote_sqlite_column_dtype(declared, &name, rows);
        col_specs.push((name, dtype));
    }
    let fields: Vec<Field> = col_specs
        .iter()
        .map(|(name, dtype)| Field::new(name, dtype.clone(), true))
        .collect();
    let schema = Arc::new(Schema::new(fields));
    if rows.is_empty() {
        return Ok((schema, None));
    }

    let mut arrays: Vec<ArrayRef> = Vec::with_capacity(col_specs.len());
    for (name, dtype) in &col_specs {
        match dtype {
            DataType::Int64 => {
                let mut b = Int64Builder::with_capacity(rows.len());
                for r in rows {
                    match r.get(name) {
                        Some(Value::Number(n)) => b.append_value(n.as_i64().unwrap_or_default()),
                        Some(Value::Bool(v)) => b.append_value(if *v { 1 } else { 0 }),
                        _ => b.append_null(),
                    }
                }
                arrays.push(Arc::new(b.finish()));
            }
            DataType::Float64 => {
                let mut b = Float64Builder::with_capacity(rows.len());
                for r in rows {
                    match r.get(name) {
                        Some(Value::Number(n)) => b.append_value(n.as_f64().unwrap_or_default()),
                        Some(Value::Bool(v)) => b.append_value(if *v { 1.0 } else { 0.0 }),
                        _ => b.append_null(),
                    }
                }
                arrays.push(Arc::new(b.finish()));
            }
            _ => {
                let mut b = StringBuilder::with_capacity(rows.len(), rows.len() * 16);
                for r in rows {
                    match r.get(name) {
                        None | Some(Value::Null) => b.append_null(),
                        Some(Value::String(s)) => b.append_value(s),
                        Some(other) => b.append_value(other.to_string()),
                    }
                }
                arrays.push(Arc::new(b.finish()));
            }
        }
    }

    let batch = RecordBatch::try_new(schema.clone(), arrays)?;
    Ok((schema, Some(batch)))
}

fn promote_sqlite_column_dtype(declared: DataType, name: &str, rows: &[Value]) -> DataType {
    match declared {
        DataType::Int64 => {
            let mut eff = DataType::Int64;
            for r in rows {
                match r.get(name) {
                    None | Some(Value::Null) | Some(Value::Bool(_)) => {}
                    Some(Value::Number(n)) if n.is_i64() => {}
                    Some(Value::Number(_)) => eff = DataType::Float64,
                    Some(_) => return DataType::Utf8,
                }
            }
            eff
        }
        DataType::Float64 => {
            for r in rows {
                match r.get(name) {
                    None | Some(Value::Null) | Some(Value::Number(_)) => {}
                    Some(_) => return DataType::Utf8,
                }
            }
            DataType::Float64
        }
        other => other,
    }
}

pub(crate) fn arrow_cell_to_json(col: &ArrayRef, row_idx: usize) -> Value {
    if col.is_null(row_idx) {
        return Value::Null;
    }
    match col.data_type() {
        DataType::Int64 => Value::from(
            col.as_any()
                .downcast_ref::<Int64Array>()
                .expect("Int64Array")
                .value(row_idx),
        ),
        DataType::Int32 => Value::from(
            col.as_any()
                .downcast_ref::<Int32Array>()
                .expect("Int32Array")
                .value(row_idx),
        ),
        DataType::UInt64 => Value::from(
            col.as_any()
                .downcast_ref::<UInt64Array>()
                .expect("UInt64Array")
                .value(row_idx),
        ),
        DataType::Float64 => {
            let v = col
                .as_any()
                .downcast_ref::<Float64Array>()
                .expect("Float64Array")
                .value(row_idx);
            if v.is_finite() {
                Value::from(v)
            } else {
                Value::Null
            }
        }
        DataType::Float32 => {
            let v = col
                .as_any()
                .downcast_ref::<Float32Array>()
                .expect("Float32Array")
                .value(row_idx);
            if v.is_finite() {
                Value::from(v)
            } else {
                Value::Null
            }
        }
        DataType::Decimal128(_, scale) => {
            let raw = col
                .as_any()
                .downcast_ref::<Decimal128Array>()
                .expect("Decimal128Array")
                .value(row_idx);
            let f = (raw as f64) / 10_f64.powi(*scale as i32);
            Value::from(f)
        }
        DataType::Boolean => Value::from(
            col.as_any()
                .downcast_ref::<BooleanArray>()
                .expect("BooleanArray")
                .value(row_idx),
        ),
        DataType::Utf8 => Value::String(
            col.as_any()
                .downcast_ref::<StringArray>()
                .expect("StringArray")
                .value(row_idx)
                .to_string(),
        ),
        DataType::LargeUtf8 => Value::String(
            col.as_any()
                .downcast_ref::<LargeStringArray>()
                .expect("LargeStringArray")
                .value(row_idx)
                .to_string(),
        ),
        DataType::Utf8View => Value::String(
            col.as_any()
                .downcast_ref::<StringViewArray>()
                .expect("StringViewArray")
                .value(row_idx)
                .to_string(),
        ),
        _ => {
            let opts = FormatOptions::default().with_timestamp_tz_format(Some("%+"));
            let rendered = ArrayFormatter::try_new(col.as_ref(), &opts)
                .ok()
                .map(|fmt| fmt.value(row_idx).to_string())
                .unwrap_or_default();
            Value::String(rendered)
        }
    }
}

/// Execute a future with a strict millisecond timeout. A zero-millisecond budget
/// (`timeout_ms == 0`) deterministically yields forever so `tokio::time::timeout`
/// always returns an elapsed error instead of racing a fast synchronous poll.
/// Boxing the inner DataFusion future also keeps caller async stack frames small.
async fn run_with_timeout<T>(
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

/// Execute a strictly read-only analytical SQL query via embedded Apache DataFusion across
/// `tables.db` tables + registered local/cached Parquet, CSV, TSV, and JSONL datasets.
pub async fn execute_analytical_sql(
    tables_db: &TablesDb,
    sources: &[AnalyticalTableSource],
    sql: &str,
    limit: usize,
    timeout_ms: u64,
) -> Result<AnalyticalQueryResult> {
    validate_readonly_sql(sql)?;
    let cap = limit.clamp(1, 2000);

    let fut = async {
        let (ctx, bound_tables) = build_session_context(tables_db, sources).await?;
        let df = ctx.sql_with_options(sql, readonly_sql_options()).await?;
        let columns: Vec<String> = df
            .schema()
            .fields()
            .iter()
            .map(|f| f.name().clone())
            .collect();
        let mut stream = df.execute_stream().await?;
        let mut rows = Vec::new();
        let mut truncated = false;

        'outer: while let Some(batch_res) = stream.next().await {
            let batch = batch_res?;
            for row_idx in 0..batch.num_rows() {
                if rows.len() >= cap {
                    truncated = true;
                    break 'outer;
                }
                let mut obj = Map::with_capacity(columns.len());
                for (col_idx, col_name) in columns.iter().enumerate() {
                    obj.insert(
                        col_name.clone(),
                        arrow_cell_to_json(batch.column(col_idx), row_idx),
                    );
                }
                rows.push(Value::Object(obj));
            }
        }

        Ok::<AnalyticalQueryResult, anyhow::Error>(AnalyticalQueryResult {
            columns,
            row_count: rows.len(),
            rows,
            truncated,
            engine: "datafusion".into(),
            bound_tables,
        })
    };

    run_with_timeout(timeout_ms, "analytical SQL query", Box::pin(fut)).await
}

/// Execute a validated read-only SQL query and materialize its Arrow result batches directly
/// into ZSTD-compressed Parquet bytes with BLAKE3 integrity digest and Arrow schema summary.
pub async fn materialize_sql_to_parquet(
    tables_db: &TablesDb,
    sources: &[AnalyticalTableSource],
    sql: &str,
    max_rows: usize,
    timeout_ms: u64,
) -> Result<MaterializedParquetOutput> {
    validate_readonly_sql(sql)?;
    let cap = max_rows.clamp(1, 500_000);

    let fut = async {
        let (ctx, _) = build_session_context(tables_db, sources).await?;
        let df = ctx.sql_with_options(sql, readonly_sql_options()).await?;
        let arrow_schema: Arc<Schema> = Arc::new(df.schema().as_arrow().clone());
        let columns: Vec<String> = arrow_schema
            .fields()
            .iter()
            .map(|f| f.name().clone())
            .collect();
        let schema_fields: Vec<Value> = arrow_schema
            .fields()
            .iter()
            .map(|f| {
                json!({
                    "name": f.name(),
                    "data_type": format!("{}", f.data_type()),
                    "nullable": f.is_nullable(),
                })
            })
            .collect();

        let props = WriterProperties::builder()
            .set_compression(Compression::ZSTD(Default::default()))
            .build();
        let mut buf: Vec<u8> = Vec::new();
        let mut writer = ArrowWriter::try_new(&mut buf, arrow_schema.clone(), Some(props))?;
        let mut stream = df.execute_stream().await?;
        let mut total_rows = 0usize;

        while let Some(batch_res) = stream.next().await {
            let batch = batch_res?;
            if total_rows + batch.num_rows() > cap {
                return Err(anyhow!(
                    "materialized SQL result exceeds maximum row limit of {} rows; narrow the query with LIMIT/filters or partition the dataset",
                    cap
                ));
            }
            total_rows += batch.num_rows();
            writer.write(&batch)?;
        }
        writer.close()?;

        let blake3_hash = blake3::hash(&buf).to_hex().to_string();
        Ok::<MaterializedParquetOutput, anyhow::Error>(MaterializedParquetOutput {
            parquet_bytes: buf,
            blake3_hash,
            row_count: total_rows,
            columns,
            schema_json: json!({
                "format": "parquet",
                "compression": "zstd",
                "row_count": total_rows,
                "fields": schema_fields,
            }),
        })
    };

    run_with_timeout(timeout_ms, "parquet materialization", Box::pin(fut)).await
}

/// Decode up to `limit` rows from in-memory Parquet bytes into a structured JSON table preview.
pub fn preview_parquet_bytes(bytes: &[u8], limit: usize) -> Result<Value> {
    let cap = limit.clamp(1, 200);
    let builder = ParquetRecordBatchReaderBuilder::try_new(bytes::Bytes::copy_from_slice(bytes))?;
    let total_rows = builder.metadata().file_metadata().num_rows().max(0) as usize;
    let schema = builder.schema().clone();
    let columns: Vec<String> = schema.fields().iter().map(|f| f.name().clone()).collect();
    let reader = builder.with_batch_size(cap).with_limit(cap).build()?;

    let mut rows = Vec::new();
    for batch_res in reader {
        let batch = batch_res?;
        for row_idx in 0..batch.num_rows() {
            let mut obj = Map::with_capacity(columns.len());
            for (col_idx, col_name) in columns.iter().enumerate() {
                obj.insert(
                    col_name.clone(),
                    arrow_cell_to_json(batch.column(col_idx), row_idx),
                );
            }
            rows.push(Value::Object(obj));
        }
    }
    let truncated = total_rows > rows.len();
    Ok(json!({
        "preview_kind": "table",
        "format": "parquet",
        "total_rows": total_rows,
        "row_count": rows.len(),
        "columns": columns,
        "rows": rows,
        "truncated": truncated,
    }))
}

/// Normalize raw tabular input (`parquet`, `csv`, `tsv`, `jsonl`/`ndjson`, or JSON row array `[{...}]`)
/// into ZSTD-compressed Apache Parquet bytes while extracting per-column summary statistics (`null_count`, `min`, `max`).
pub async fn ingest_tabular_bytes_to_parquet(
    raw_bytes: &[u8],
    format_hint: Option<&str>,
    max_rows: usize,
    timeout_ms: u64,
) -> Result<MaterializedParquetOutput> {
    if raw_bytes.is_empty() {
        return Err(anyhow!("tabular payload is empty"));
    }
    let hint = format_hint
        .map(|s| s.trim().trim_start_matches('.').to_ascii_lowercase())
        .unwrap_or_default();
    let eff_fmt = if raw_bytes.starts_with(b"PAR1") || hint == "parquet" {
        "parquet"
    } else if hint == "csv" {
        "csv"
    } else if hint == "tsv" {
        "tsv"
    } else if matches!(hint.as_str(), "jsonl" | "ndjson" | "json") {
        "json"
    } else {
        let Ok(raw_str) = std::str::from_utf8(raw_bytes) else {
            return Err(anyhow!("binary payload is not Parquet and no --format was specified"));
        };
        let trimmed = raw_str.trim_start();
        if trimmed.starts_with('[') || trimmed.starts_with('{') {
            "json"
        } else if trimmed.lines().next().is_some_and(|l| l.contains('\t')) {
            "tsv"
        } else {
            "csv"
        }
    };

    let normalized_jsonl: Option<Vec<u8>> = if eff_fmt == "json" {
        let trimmed = match std::str::from_utf8(raw_bytes) {
            Ok(s) => s.trim(),
            Err(e) => return Err(anyhow!("invalid UTF-8 in JSON payload: {}", e)),
        };
        if trimmed.starts_with('[') {
            let arr: Vec<Value> = match serde_json::from_str(trimmed) {
                Ok(a) => a,
                Err(e) => return Err(anyhow!("invalid JSON row array: {}", e)),
            };
            if arr.is_empty() {
                return Err(anyhow!("JSON row array is empty"));
            }
            let mut out = Vec::new();
            for item in arr {
                if !item.is_object() {
                    return Err(anyhow!("JSON array elements must be row objects"));
                }
                serde_json::to_writer(&mut out, &item)?;
                out.push(b'\n');
            }
            Some(out)
        } else {
            None
        }
    } else {
        None
    };

    let suffix = match eff_fmt {
        "parquet" => ".parquet",
        "csv" => ".csv",
        "tsv" => ".tsv",
        _ => ".jsonl",
    };
    let payload_slice = normalized_jsonl.as_deref().unwrap_or(raw_bytes);
    struct TempIngestFile( std::path::PathBuf );
    impl Drop for TempIngestFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    let tmp_hash = &blake3::hash(payload_slice).to_hex()[..16];
    let tmp_nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let tmp = TempIngestFile(std::env::temp_dir().join(format!(
        "kernel_ingest_{}_{}_{}{}",
        std::process::id(),
        tmp_nanos,
        tmp_hash,
        suffix
    )));
    std::fs::write(&tmp.0, payload_slice)?;
    let tmp_path_str = tmp.0.to_string_lossy().to_string();

    let cap = max_rows.clamp(1, 2_000_000);
    let fut = async {
        let ctx = SessionContext::new();
        match eff_fmt {
            "parquet" => {
                ctx.register_parquet("ingest_src", &tmp_path_str, ParquetReadOptions::default()).await?;
            }
            "csv" | "tsv" => {
                let delim = if eff_fmt == "tsv" { b'\t' } else { b',' };
                let ext = if eff_fmt == "tsv" { ".tsv" } else { ".csv" };
                let probe_opts = CsvReadOptions::new()
                    .has_header(true)
                    .delimiter(delim)
                    .file_extension(ext);
                let probed = ctx.read_csv(&tmp_path_str, probe_opts).await?;
                let inferred = probed.schema().as_arrow().clone();
                let patched_fields: Vec<Field> = inferred
                    .fields()
                    .iter()
                    .map(|f| {
                        if matches!(f.data_type(), DataType::Timestamp(_, None)) {
                            Field::new(f.name(), DataType::Utf8, f.is_nullable())
                        } else {
                            f.as_ref().clone()
                        }
                    })
                    .collect();
                let patched_schema = Schema::new(patched_fields);
                let final_opts = CsvReadOptions::new()
                    .has_header(true)
                    .delimiter(delim)
                    .file_extension(ext)
                    .schema(&patched_schema);
                ctx.register_csv("ingest_src", &tmp_path_str, final_opts).await?;
            }
            _ => {
                let json_opts = JsonReadOptions::default().file_extension(".jsonl");
                ctx.register_json("ingest_src", &tmp_path_str, json_opts).await?;
            }
        }
        let df = ctx
        .sql_with_options("SELECT * FROM ingest_src", readonly_sql_options())
        .await?;
        let arrow_schema = Arc::new(df.schema().as_arrow().clone());
        let columns: Vec<String> = arrow_schema
            .fields()
            .iter()
            .map(|f| f.name().clone())
            .collect();
        let props = WriterProperties::builder()
            .set_compression(Compression::ZSTD(Default::default()))
            .build();
        let mut buf: Vec<u8> = Vec::new();
        let mut writer = ArrowWriter::try_new(&mut buf, arrow_schema.clone(), Some(props))?;
        let mut stream = df.execute_stream().await?;
        let mut total_rows = 0usize;
        let col_len = columns.len();
        let mut null_counts = vec![0usize; col_len];
        let mut num_mins: Vec<Option<f64>> = vec![None; col_len];
        let mut num_maxs: Vec<Option<f64>> = vec![None; col_len];

        while let Some(batch_res) = stream.next().await {
            let batch = batch_res?;
            if total_rows + batch.num_rows() > cap {
                return Err(anyhow!(
                    "tabular payload exceeds maximum row limit of {} rows; register large datasets zero-copy via `chaosfold asset register` or partition the dataset",
                    cap
                ));
            }
            for r in 0..batch.num_rows() {
                for c in 0..col_len {
                    let cell = arrow_cell_to_json(batch.column(c), r);
                    if cell.is_null() {
                        null_counts[c] += 1;
                    } else if let Some(v) = cell.as_f64() {
                        num_mins[c] = Some(num_mins[c].map_or(v, |m| m.min(v)));
                        num_maxs[c] = Some(num_maxs[c].map_or(v, |m| m.max(v)));
                    }
                }
            }
            total_rows += batch.num_rows();
            writer.write(&batch)?;
        }
        writer.close()?;

        let schema_fields: Vec<Value> = arrow_schema
            .fields()
            .iter()
            .enumerate()
            .map(|(i, f)| {
                let mut field_obj = Map::new();
                field_obj.insert("name".into(), json!(f.name()));
                field_obj.insert("data_type".into(), json!(format!("{}", f.data_type())));
                field_obj.insert("nullable".into(), json!(f.is_nullable()));
                field_obj.insert("null_count".into(), json!(null_counts[i]));
                if let (Some(mn), Some(mx)) = (num_mins[i], num_maxs[i]) {
                    field_obj.insert("min".into(), json!(mn));
                    field_obj.insert("max".into(), json!(mx));
                }
                Value::Object(field_obj)
            })
            .collect();
        let blake3_hash = blake3::hash(&buf).to_hex().to_string();
        Ok::<MaterializedParquetOutput, anyhow::Error>(MaterializedParquetOutput {
            parquet_bytes: buf,
            blake3_hash,
            row_count: total_rows,
            columns,
            schema_json: json!({
                "format": "parquet",
                "source_format": eff_fmt,
                "compression": "zstd",
                "row_count": total_rows,
                "fields": schema_fields,
            }),
        })
    };

    run_with_timeout(timeout_ms, "tabular parquet ingestion", Box::pin(fut)).await
}

/// Reject nested Arrow columns (`List`, `Struct`, `Map`, etc.) before JSON-roundtrip `--pk` merge
/// so complex Parquet types are never silently downgraded to `Utf8`.
/// Returns `Err` on unreadable/corrupt Parquet bytes, `Ok(Some(msg))` when a nested column is present,
/// and `Ok(None)` when all columns are scalar.
pub fn ensure_scalar_parquet_schema(bytes: &[u8]) -> Result<Option<String>> {
    let builder = ParquetRecordBatchReaderBuilder::try_new(bytes::Bytes::copy_from_slice(bytes))?;
    for field in builder.schema().fields() {
        if field.data_type().is_nested() {
            return Ok(Some(format!(
                "--pk merge only supports scalar columns; column '{}' has nested type {}. Rewrite the dataset without --pk instead.",
                field.name(),
                field.data_type()
            )));
        }
    }
    Ok(None)
}

/// Decode all scalar rows (up to `max_rows`) from Parquet bytes for `--pk` merge.
/// Returns `Err` on unreadable/corrupt Parquet bytes, `Ok(Err(msg))` when a nested column is present,
/// and `Ok(Ok((columns, rows)))` when all columns are scalar.
pub fn decode_scalar_parquet_rows(
    bytes: &[u8],
    max_rows: usize,
) -> Result<std::result::Result<(Vec<String>, Vec<Map<String, Value>>), String>> {
    if let Some(nested_msg) = ensure_scalar_parquet_schema(bytes)? {
        return Ok(Err(nested_msg));
    }
    Ok(Ok(decode_parquet_rows(bytes, max_rows)?))
}

/// Decode all rows (up to `max_rows`) from Parquet bytes into `Map<String, Value>` records + column names.
pub fn decode_parquet_rows(bytes: &[u8], max_rows: usize) -> Result<(Vec<String>, Vec<Map<String, Value>>)> {
    let cap = max_rows.clamp(1, 500_000);
    let builder = ParquetRecordBatchReaderBuilder::try_new(bytes::Bytes::copy_from_slice(bytes))?;
    let schema = builder.schema().clone();
    let columns: Vec<String> = schema.fields().iter().map(|f| f.name().clone()).collect();
    let reader = builder.with_batch_size(4096).with_limit(cap).build()?;
    let mut rows = Vec::new();
    for batch_res in reader {
        let batch = batch_res?;
        for r in 0..batch.num_rows() {
            let mut obj = Map::with_capacity(columns.len());
            for (c, col_name) in columns.iter().enumerate() {
                obj.insert(col_name.clone(), arrow_cell_to_json(batch.column(c), r));
            }
            rows.push(obj);
        }
    }
    Ok((columns, rows))
}

/// Compute a deterministic CPU diff between two Parquet snapshots (schema delta, row count delta,
/// optional keyed row additions/removals/modifications, and numeric column mean shifts).
pub fn diff_parquet_bytes(
    left_bytes: &[u8],
    right_bytes: &[u8],
    join_keys: &[String],
) -> Result<Value> {
    diff_parquet_bytes_with_limit(left_bytes, right_bytes, join_keys, 500_000)
}

pub fn diff_parquet_bytes_with_limit(
    left_bytes: &[u8],
    right_bytes: &[u8],
    join_keys: &[String],
    max_rows: usize,
) -> Result<Value> {
    let cap = max_rows.clamp(1, 500_000);
    let left_total =
        ParquetRecordBatchReaderBuilder::try_new(bytes::Bytes::copy_from_slice(left_bytes))?
            .metadata()
            .file_metadata()
            .num_rows()
            .max(0) as usize;
    let right_total =
        ParquetRecordBatchReaderBuilder::try_new(bytes::Bytes::copy_from_slice(right_bytes))?
            .metadata()
            .file_metadata()
            .num_rows()
            .max(0) as usize;
    if left_total > cap || right_total > cap {
        return Err(anyhow!(
            "parquet diff exceeds maximum row limit of {} rows (left={}, right={})",
            cap,
            left_total,
            right_total
        ));
    }
    let (left_cols, left_rows) = decode_parquet_rows(left_bytes, cap)?;
    let (right_cols, right_rows) = decode_parquet_rows(right_bytes, cap)?;
    let left_set: HashSet<&str> = left_cols.iter().map(String::as_str).collect();
    let right_set: HashSet<&str> = right_cols.iter().map(String::as_str).collect();

    let added_columns: Vec<String> = right_cols
        .iter()
        .filter(|c| !left_set.contains(c.as_str()))
        .cloned()
        .collect();
    let removed_columns: Vec<String> = left_cols
        .iter()
        .filter(|c| !right_set.contains(c.as_str()))
        .cloned()
        .collect();
    let common_columns: Vec<String> = right_cols
        .iter()
        .filter(|c| left_set.contains(c.as_str()))
        .cloned()
        .collect();

    let mut numeric_shifts = Vec::new();
    for col in &common_columns {
        if join_keys.iter().any(|k| k == col) {
            continue;
        }
        let l_vals: Vec<f64> = left_rows
            .iter()
            .filter_map(|r| r.get(col).and_then(Value::as_f64))
            .collect();
        let r_vals: Vec<f64> = right_rows
            .iter()
            .filter_map(|r| r.get(col).and_then(Value::as_f64))
            .collect();
        if !l_vals.is_empty() && !r_vals.is_empty() {
            let l_mean = l_vals.iter().sum::<f64>() / (l_vals.len() as f64);
            let r_mean = r_vals.iter().sum::<f64>() / (r_vals.len() as f64);
            numeric_shifts.push(json!({
                "column": col,
                "left_mean": (l_mean * 1e6).round() / 1e6,
                "right_mean": (r_mean * 1e6).round() / 1e6,
                "delta_mean": ((r_mean - l_mean) * 1e6).round() / 1e6,
            }));
        }
    }

    let keyed_diff = if !join_keys.is_empty() {
        for k in join_keys {
            if !left_set.contains(k.as_str()) || !right_set.contains(k.as_str()) {
                return Err(anyhow!(
                    "join key '{}' must exist in both left and right versions",
                    k
                ));
            }
        }
        let key_of = |row: &Map<String, Value>| -> String {
            let vals: Vec<&Value> = join_keys
                .iter()
                .map(|k| row.get(k).unwrap_or(&Value::Null))
                .collect();
            serde_json::to_string(&vals).expect("serialize join key tuple")
        };
        let mut l_map: std::collections::BTreeMap<String, &Map<String, Value>> =
            std::collections::BTreeMap::new();
        for r in &left_rows {
            let k = key_of(r);
            if l_map.insert(k.clone(), r).is_some() {
                return Err(anyhow!(
                    "duplicate join key {} in left version for --on {:?}; keyed diff requires unique keys",
                    k,
                    join_keys
                ));
            }
        }
        let mut r_map: std::collections::BTreeMap<String, &Map<String, Value>> =
            std::collections::BTreeMap::new();
        for r in &right_rows {
            let k = key_of(r);
            if r_map.insert(k.clone(), r).is_some() {
                return Err(anyhow!(
                    "duplicate join key {} in right version for --on {:?}; keyed diff requires unique keys",
                    k,
                    join_keys
                ));
            }
        }
        let mut added_keys = 0usize;
        let mut removed_keys = 0usize;
        let mut modified_keys = 0usize;
        let mut unchanged_keys = 0usize;
        for (k, r_row) in &r_map {
            match l_map.get(k) {
                None => added_keys += 1,
                Some(l_row) => {
                    let changed = common_columns
                        .iter()
                        .any(|c| l_row.get(c) != r_row.get(c));
                    if changed {
                        modified_keys += 1;
                    } else {
                        unchanged_keys += 1;
                    }
                }
            }
        }
        for k in l_map.keys() {
            if !r_map.contains_key(k) {
                removed_keys += 1;
            }
        }
        json!({
            "join_keys": join_keys,
            "added_keys": added_keys,
            "removed_keys": removed_keys,
            "modified_keys": modified_keys,
            "unchanged_keys": unchanged_keys,
        })
    } else {
        Value::Null
    };

    Ok(json!({
        "left_rows": left_rows.len(),
        "right_rows": right_rows.len(),
        "row_delta": (right_rows.len() as i64) - (left_rows.len() as i64),
        "added_columns": added_columns,
        "removed_columns": removed_columns,
        "common_columns": common_columns,
        "keyed_diff": keyed_diff,
        "numeric_shifts": numeric_shifts,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use datafusion::arrow::array::{Date32Array, Float32Array, Int32Array, LargeStringArray};
    use kernel_store::tables_db::ColumnDef;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn validates_readonly_sql_names_and_formats() {
        assert!(validate_readonly_sql("SELECT 1").is_ok());
        assert!(validate_readonly_sql("WITH cte AS (SELECT 1 AS a) SELECT * FROM cte").is_ok());
        assert!(validate_readonly_sql("EXPLAIN SELECT 1").is_ok());
        assert!(validate_readonly_sql("   ").is_err());
        assert!(validate_readonly_sql("SELECT FROM").is_err());
        assert!(validate_readonly_sql("SELECT 1; SELECT 2").is_err());
        assert!(validate_readonly_sql("DROP TABLE foo").is_err());
        assert!(validate_readonly_sql("DELETE FROM foo").is_err());
        assert!(validate_readonly_sql("INSERT INTO foo VALUES (1)").is_err());
        assert!(validate_readonly_sql("CREATE TABLE foo (x INT)").is_err());

        assert_eq!(sanitize_sql_table_name("Telemetry Live Parquet (v1)"), "telemetry_live_parquet_v1");
        assert_eq!(sanitize_sql_table_name("2026_metrics.parquet"), "t_2026_metrics_parquet");
        assert_eq!(sanitize_sql_table_name("!!!"), "asset");
        assert_eq!(sanitize_sql_table_name(&"a".repeat(80)).len(), 60);

        assert_eq!(
            detect_analytical_format("s3://bkt/a.parquet?sig=1", "raw_blob"),
            Some(AnalyticalFormat::Parquet)
        );
        assert_eq!(
            detect_analytical_format("/data/prefix/", "parquet_dataset"),
            Some(AnalyticalFormat::Parquet)
        );
        assert_eq!(
            detect_analytical_format("/tmp/a.csv", "raw_blob"),
            Some(AnalyticalFormat::Csv)
        );
        assert_eq!(
            detect_analytical_format("/tmp/a.tsv", "raw_blob"),
            Some(AnalyticalFormat::Tsv)
        );
        assert_eq!(
            detect_analytical_format("/tmp/a.jsonl", "raw_blob"),
            Some(AnalyticalFormat::Jsonl)
        );
        assert_eq!(
            detect_analytical_format("/tmp/a.ndjson", "raw_blob"),
            Some(AnalyticalFormat::Jsonl)
        );
        assert_eq!(detect_analytical_format("/tmp/a.pdf", "raw_blob"), None);
    }

    #[test]
    fn covers_arrow_cell_conversions_and_snapshot_validation() {
        let i64_arr: ArrayRef = Arc::new(Int64Array::from(vec![Some(7), None]));
        let i32_arr: ArrayRef = Arc::new(Int32Array::from(vec![Some(3)]));
        let u64_arr: ArrayRef = Arc::new(UInt64Array::from(vec![Some(9)]));
        let f64_arr: ArrayRef = Arc::new(Float64Array::from(vec![Some(1.5), Some(f64::NAN)]));
        let f32_arr: ArrayRef = Arc::new(Float32Array::from(vec![Some(2.5f32), Some(f32::INFINITY)]));
        let dec_arr: ArrayRef = Arc::new(
            Decimal128Array::from(vec![Some(12345i128)])
                .with_precision_and_scale(10, 2)
                .unwrap(),
        );
        let bool_arr: ArrayRef = Arc::new(BooleanArray::from(vec![Some(true)]));
        let str_arr: ArrayRef = Arc::new(StringArray::from(vec![Some("hi")]));
        let lstr_arr: ArrayRef = Arc::new(LargeStringArray::from(vec![Some("big")]));
        let vstr_arr: ArrayRef = Arc::new(StringViewArray::from(vec![Some("view")]));
        let date_arr: ArrayRef = Arc::new(Date32Array::from(vec![Some(0)]));

        assert_eq!(arrow_cell_to_json(&i64_arr, 0), json!(7));
        assert_eq!(arrow_cell_to_json(&i64_arr, 1), Value::Null);
        assert_eq!(arrow_cell_to_json(&i32_arr, 0), json!(3));
        assert_eq!(arrow_cell_to_json(&u64_arr, 0), json!(9));
        assert_eq!(arrow_cell_to_json(&f64_arr, 0), json!(1.5));
        assert_eq!(arrow_cell_to_json(&f64_arr, 1), Value::Null);
        assert_eq!(arrow_cell_to_json(&f32_arr, 0), json!(2.5));
        assert_eq!(arrow_cell_to_json(&f32_arr, 1), Value::Null);
        assert_eq!(arrow_cell_to_json(&dec_arr, 0), json!(123.45));
        assert_eq!(arrow_cell_to_json(&bool_arr, 0), json!(true));
        assert_eq!(arrow_cell_to_json(&str_arr, 0), json!("hi"));
        assert_eq!(arrow_cell_to_json(&lstr_arr, 0), json!("big"));
        assert_eq!(arrow_cell_to_json(&vstr_arr, 0), json!("view"));
        assert_eq!(arrow_cell_to_json(&date_arr, 0), json!("1970-01-01"));

        // Snapshot error & lossless weak-typed SQLite column promotion (Int->Float->Utf8)
        assert!(snapshot_to_record_batch(&json!({})).is_err());
        assert!(snapshot_to_record_batch(&json!({"columns": []})).is_err());
        let mixed = json!({
            "columns": [
                {"name": "ci_int", "col_type": "INTEGER"},
                {"name": "ci_float", "col_type": "INTEGER"},
                {"name": "ci_text", "col_type": "INTEGER"},
                {"name": "cf_pure", "col_type": "REAL"},
                {"name": "cf_text", "col_type": "REAL"},
                {"name": "cs", "col_type": "TEXT"}
            ],
            "rows": [
                {"ci_int": 7, "ci_float": 4.9, "ci_text": 4.9, "cf_pure": 1.25, "cf_text": 1.25, "cs": 99},
                {"ci_int": true, "ci_float": true, "ci_text": true, "cf_pure": null, "cf_text": null, "cs": null},
                {"ci_int": false, "ci_float": false, "ci_text": false, "cf_pure": 2.5, "cf_text": "bad", "cs": "ok"},
                {"ci_int": null, "ci_float": null, "ci_text": "bad", "cf_pure": null, "cf_text": null}
            ]
        });
        let (mixed_schema, batch_opt) = snapshot_to_record_batch(&mixed).unwrap();
        let batch = batch_opt.unwrap();
        assert_eq!(batch.num_rows(), 4);
        assert_eq!(mixed_schema.field(0).data_type(), &DataType::Int64);
        assert_eq!(mixed_schema.field(1).data_type(), &DataType::Float64);
        assert_eq!(mixed_schema.field(2).data_type(), &DataType::Utf8);
        assert_eq!(mixed_schema.field(3).data_type(), &DataType::Float64);
        assert_eq!(mixed_schema.field(4).data_type(), &DataType::Utf8);
        assert_eq!(mixed_schema.field(5).data_type(), &DataType::Utf8);
        assert_eq!(arrow_cell_to_json(batch.column(0), 0), json!(7));
        assert_eq!(arrow_cell_to_json(batch.column(0), 1), json!(1));
        assert_eq!(arrow_cell_to_json(batch.column(0), 2), json!(0));
        assert_eq!(arrow_cell_to_json(batch.column(0), 3), Value::Null);
        assert_eq!(arrow_cell_to_json(batch.column(1), 0), json!(4.9));
        assert_eq!(arrow_cell_to_json(batch.column(1), 1), json!(1.0));
        assert_eq!(arrow_cell_to_json(batch.column(1), 2), json!(0.0));
        assert_eq!(arrow_cell_to_json(batch.column(1), 3), Value::Null);
        assert_eq!(arrow_cell_to_json(batch.column(2), 0), json!("4.9"));
        assert_eq!(arrow_cell_to_json(batch.column(2), 3), json!("bad"));
        assert_eq!(arrow_cell_to_json(batch.column(3), 0), json!(1.25));
        assert_eq!(arrow_cell_to_json(batch.column(4), 0), json!("1.25"));
        assert_eq!(arrow_cell_to_json(batch.column(4), 2), json!("bad"));
        assert_eq!(arrow_cell_to_json(batch.column(5), 0), json!("99"));
    }

    #[tokio::test]
    async fn ensure_scalar_parquet_schema_accepts_scalar_and_rejects_nested() {
        let scalar_pq = ingest_tabular_bytes_to_parquet(
            b"{\"service\":\"api\",\"p99_ms\":12.5}\n",
            Some("jsonl"),
            100,
            5_000,
        )
        .await
        .unwrap();
        assert_eq!(ensure_scalar_parquet_schema(&scalar_pq.parquet_bytes).unwrap(), None);
        let nested_pq = ingest_tabular_bytes_to_parquet(
            b"{\"service\":\"api\",\"tags\":[\"edge\",\"v1\"]}\n",
            Some("jsonl"),
            100,
            5_000,
        )
        .await
        .unwrap();
        let nested_msg = ensure_scalar_parquet_schema(&nested_pq.parquet_bytes)
            .unwrap()
            .expect("nested schema message");
        assert!(nested_msg.contains("only supports scalar columns"));
    }

    #[tokio::test]
    async fn unified_sql_joins_sqlite_csv_tsv_jsonl_parquet_dir_and_materializes() {
        let dir = tempdir().unwrap();
        let db = TablesDb::open(dir.path()).unwrap();

        // 1. Populated + empty tables in tables.db
        db.create_table(
            "scores",
            &[
                ColumnDef {
                    name: "service".into(),
                    col_type: "TEXT".into(),
                },
                ColumnDef {
                    name: "rank".into(),
                    col_type: "INTEGER".into(),
                },
                ColumnDef {
                    name: "score".into(),
                    col_type: "REAL".into(),
                },
            ],
        )
        .unwrap();
        db.create_table(
            "empty_tbl",
            &[ColumnDef {
                name: "k".into(),
                col_type: "TEXT".into(),
            }],
        )
        .unwrap();
        let mut r1 = Map::new();
        r1.insert("service".into(), json!("SVC-A"));
        r1.insert("rank".into(), json!(1));
        r1.insert("score".into(), json!(0.95));
        let mut r2 = Map::new();
        r2.insert("service".into(), json!("SVC-B"));
        r2.insert("rank".into(), json!(2));
        r2.insert("score".into(), json!(0.82));
        db.upsert_rows("scores", &[r1, r2]).unwrap();

        // 2. Local CSV, TSV, JSONL files
        let csv_path = dir.path().join("latencies.csv");
        fs::write(&csv_path, "service,p99_ms\nSVC-A,142.5\nSVC-B,195.0\nSVC-C,228.0\n").unwrap();
        let csv_dir = dir.path().join("csv_dir");
        fs::create_dir_all(&csv_dir).unwrap();
        fs::write(csv_dir.join("part0.csv"), "service,tier\nSVC-A,Core\nSVC-B,Core\n").unwrap();

        let tsv_path = dir.path().join("notes.tsv");
        fs::write(&tsv_path, "service\ttag\nSVC-A\ttier_one\n").unwrap();

        let jsonl_path = dir.path().join("events.jsonl");
        fs::write(
            &jsonl_path,
            "{\"service\":\"SVC-A\",\"event\":\"deploy\"}\n{\"service\":\"SVC-B\",\"event\":\"scale\"}\n",
        )
        .unwrap();

        let base_sources = vec![
            AnalyticalTableSource {
                table_name: "scores".into(),
                asset_id: None,
                asset_uri: None,
                title: "scores".into(),
                format: AnalyticalFormat::SqliteTable,
                location: "scores".into(),
                source_kind: "tables_db".into(),
            },
            AnalyticalTableSource {
                table_name: "missing_file".into(),
                asset_id: None,
                asset_uri: None,
                title: "missing".into(),
                format: AnalyticalFormat::Csv,
                location: dir.path().join("does_not_exist.csv").to_string_lossy().into(),
                source_kind: "local_fs".into(),
            },
            AnalyticalTableSource {
                table_name: "latencies".into(),
                asset_id: Some("ast_csv".into()),
                asset_uri: Some("file:///latencies.csv".into()),
                title: "Latencies CSV".into(),
                format: AnalyticalFormat::Csv,
                location: csv_path.to_string_lossy().into(),
                source_kind: "local_fs".into(),
            },
            AnalyticalTableSource {
                table_name: "tiers".into(),
                asset_id: Some("ast_csv_dir".into()),
                asset_uri: Some("file:///csv_dir".into()),
                title: "Tiers Dir".into(),
                format: AnalyticalFormat::Csv,
                location: csv_dir.to_string_lossy().into(),
                source_kind: "local_fs".into(),
            },
            AnalyticalTableSource {
                table_name: "notes".into(),
                asset_id: Some("ast_tsv".into()),
                asset_uri: Some("file:///notes.tsv".into()),
                title: "Notes TSV".into(),
                format: AnalyticalFormat::Tsv,
                location: tsv_path.to_string_lossy().into(),
                source_kind: "local_fs".into(),
            },
            AnalyticalTableSource {
                table_name: "events".into(),
                asset_id: Some("ast_jsonl".into()),
                asset_uri: Some("file:///events.jsonl".into()),
                title: "Events JSONL".into(),
                format: AnalyticalFormat::Jsonl,
                location: jsonl_path.to_string_lossy().into(),
                source_kind: "local_fs".into(),
            },
        ];

        // 3. Cross-source 4-way JOIN (tables.db + CSV + CSV dir + TSV + JSONL)
        let joined = execute_analytical_sql(
            &db,
            &base_sources,
            "SELECT s.service, s.score, p.p99_ms, sec.tier, n.tag, e.event
             FROM scores s
             JOIN latencies p ON s.service = p.service
             JOIN tiers sec ON s.service = sec.service
             LEFT JOIN notes n ON s.service = n.service
             JOIN events e ON s.service = e.service
             ORDER BY s.rank ASC",
            10,
            10_000,
        )
        .await
        .unwrap();
        assert_eq!(joined.engine, "datafusion");
        assert_eq!(joined.row_count, 2);
        assert!(!joined.truncated);
        assert_eq!(joined.rows[0]["service"], json!("SVC-A"));
        assert_eq!(joined.rows[0]["p99_ms"], json!(142.5));
        assert_eq!(joined.rows[0]["tag"], json!("tier_one"));
        assert_eq!(joined.rows[1]["tag"], Value::Null);

        // Truncation check (limit = 1 out of 2 rows)
        let trunc = execute_analytical_sql(
            &db,
            &base_sources,
            "SELECT service FROM latencies ORDER BY service ASC",
            1,
            10_000,
        )
        .await
        .unwrap();
        assert_eq!(trunc.row_count, 1);
        assert!(trunc.truncated);

        // 4. Materialize cross-source JOIN into ZSTD Parquet bytes (both full and capped rows)
        let mat = materialize_sql_to_parquet(
            &db,
            &base_sources,
            "SELECT s.service, s.score, p.p99_ms FROM scores s JOIN latencies p ON s.service = p.service ORDER BY s.rank ASC",
            100,
            10_000,
        )
        .await
        .unwrap();
        assert_eq!(mat.row_count, 2);
        assert!(!mat.parquet_bytes.is_empty());
        assert_eq!(mat.blake3_hash.len(), 64);

        let mat_overflow = materialize_sql_to_parquet(
            &db,
            &base_sources,
            "SELECT service FROM latencies ORDER BY service ASC",
            1,
            10_000,
        )
        .await;
        assert!(mat_overflow.is_err());
        assert!(mat_overflow
            .unwrap_err()
            .to_string()
            .contains("exceeds maximum row limit"));

        // Write materialized Parquet into a partitioned directory and query it back via DataFusion!
        let pq_dir = dir.path().join("pq_out");
        fs::create_dir_all(&pq_dir).unwrap();
        let pq_file = pq_dir.join("part-000.parquet");
        fs::write(&pq_file, &mat.parquet_bytes).unwrap();

        let pq_sources = vec![
            AnalyticalTableSource {
                table_name: "pq_single".into(),
                asset_id: None,
                asset_uri: None,
                title: "Parquet Single".into(),
                format: AnalyticalFormat::Parquet,
                location: pq_file.to_string_lossy().into(),
                source_kind: "local_fs".into(),
            },
            AnalyticalTableSource {
                table_name: "pq_folder".into(),
                asset_id: None,
                asset_uri: None,
                title: "Parquet Folder".into(),
                format: AnalyticalFormat::Parquet,
                location: pq_dir.to_string_lossy().into(),
                source_kind: "local_fs".into(),
            },
            AnalyticalTableSource {
                table_name: "sqlite_noop".into(),
                asset_id: None,
                asset_uri: None,
                title: "SQLite Noop".into(),
                format: AnalyticalFormat::SqliteTable,
                location: String::new(),
                source_kind: "tables_db".into(),
            },
        ];
        let pq_res = execute_analytical_sql(
            &db,
            &pq_sources,
            "SELECT COUNT(*) AS n, SUM(p99_ms) AS total_p99 FROM pq_folder",
            10,
            10_000,
        )
        .await
        .unwrap();
        assert_eq!(pq_res.rows[0]["n"], json!(2));
        assert_eq!(pq_res.rows[0]["total_p99"], json!(337.5));

        // Exact cap boundary during materialization (2 rows with max_rows = 2)
        let mat_exact = materialize_sql_to_parquet(
            &db,
            &pq_sources,
            "SELECT service FROM pq_single ORDER BY service ASC",
            2,
            10_000,
        )
        .await
        .unwrap();
        assert_eq!(mat_exact.row_count, 2);

        // In-memory Parquet preview (full, truncated, and invalid bytes)
        let prev_full = preview_parquet_bytes(&mat.parquet_bytes, 50).unwrap();
        assert_eq!(prev_full["preview_kind"], "table");
        assert_eq!(prev_full["total_rows"], 2);
        assert_eq!(prev_full["row_count"], 2);
        assert_eq!(prev_full["truncated"], false);
        let prev_trunc = preview_parquet_bytes(&mat.parquet_bytes, 1).unwrap();
        assert_eq!(prev_trunc["row_count"], 1);
        assert_eq!(prev_trunc["truncated"], true);
        assert!(preview_parquet_bytes(b"not-a-parquet", 10).is_err());

        // Zero-millisecond timeout deterministically covers timeout error closures
        let timeout_sql = execute_analytical_sql(
            &db,
            &pq_sources,
            "SELECT * FROM pq_single",
            10,
            0,
        )
        .await;
        assert!(timeout_sql.is_err());
        let timeout_mat = materialize_sql_to_parquet(
            &db,
            &pq_sources,
            "SELECT * FROM pq_single",
            10,
            0,
        )
        .await;
        assert!(timeout_mat.is_err());
    }

    #[tokio::test]
    async fn tabular_ingest_and_parquet_diff_cover_all_formats_stats_and_errors() {
        // Error branches
        assert!(ingest_tabular_bytes_to_parquet(b"", None, 100, 5000).await.is_err());
        assert!(ingest_tabular_bytes_to_parquet(&[0xff, 0x00, 0xfe], None, 100, 5000)
            .await
            .is_err());
        assert!(ingest_tabular_bytes_to_parquet(&[0xff, 0xfe], Some("json"), 100, 5000)
            .await
            .is_err());
        assert!(ingest_tabular_bytes_to_parquet(b"not-json", Some("json"), 100, 5000)
            .await
            .is_err());
        assert!(ingest_tabular_bytes_to_parquet(b"[bad", None, 100, 5000)
            .await
            .is_err());
        assert!(ingest_tabular_bytes_to_parquet(b"[]", None, 100, 5000)
            .await
            .is_err());
        assert!(ingest_tabular_bytes_to_parquet(b"[1, 2]", None, 100, 5000)
            .await
            .is_err());

        // 1. JSON array -> Parquet v1 (with null_count & numeric min/max)
        let v1_json = br#"[
            {"service": "ALPHA", "p99_ms": 1.2, "note": "base"},
            {"service": "BETA", "p99_ms": 1.8, "note": null},
            {"service": "DELTA", "p99_ms": 0.9, "note": "drop"}
        ]"#;
        let p_v1 = ingest_tabular_bytes_to_parquet(v1_json, None, 100, 5000)
            .await
            .unwrap();
        assert_eq!(p_v1.row_count, 3);

        // Exact row cap succeeds; overflowing row cap errors (never silently drops rows) + 0ms timeout error
        let exact = ingest_tabular_bytes_to_parquet(v1_json, Some("json"), 3, 5000)
            .await
            .unwrap();
        assert_eq!(exact.row_count, 3);
        let overflow = ingest_tabular_bytes_to_parquet(v1_json, Some("json"), 2, 5000).await;
        assert!(overflow.is_err());
        assert!(overflow
            .unwrap_err()
            .to_string()
            .contains("exceeds maximum row limit"));
        assert!(ingest_tabular_bytes_to_parquet(v1_json, None, 100, 0)
            .await
            .is_err());
        // Diff fails closed when either snapshot exceeds row limit instead of returning row_delta = 0
        let diff_overflow =
            diff_parquet_bytes_with_limit(&p_v1.parquet_bytes, &p_v1.parquet_bytes, &[], 2);
        assert!(diff_overflow.is_err());
        assert!(diff_overflow
            .unwrap_err()
            .to_string()
            .contains("exceeds maximum row limit"));

        // 2. Auto-detected CSV, explicit CSV, auto-detected TSV, explicit TSV, JSONL, and Parquet re-ingest
        let csv_auto = ingest_tabular_bytes_to_parquet(b"service,p99_ms\nALPHA,1.5\n", None, 100, 5000)
            .await
            .unwrap();
        assert_eq!(csv_auto.row_count, 1);
        let csv_exp =
            ingest_tabular_bytes_to_parquet(b"service,p99_ms\nALPHA,1.5\n", Some("csv"), 100, 5000)
                .await
                .unwrap();
        assert_eq!(csv_exp.row_count, 1);
        let tsv_auto = ingest_tabular_bytes_to_parquet(b"service\tp99_ms\nALPHA\t1.5\n", None, 100, 5000)
            .await
            .unwrap();
        assert_eq!(tsv_auto.row_count, 1);
        let tsv_exp =
            ingest_tabular_bytes_to_parquet(b"service\tp99_ms\nALPHA\t1.5\n", Some("tsv"), 100, 5000)
                .await
                .unwrap();
        assert_eq!(tsv_exp.row_count, 1);
        let pq_re = ingest_tabular_bytes_to_parquet(&p_v1.parquet_bytes, None, 100, 5000)
            .await
            .unwrap();
        assert_eq!(pq_re.row_count, 3);

        // 3. JSONL -> Parquet v2 (ALPHA modified, BETA unchanged, DELTA removed, GAMMA added, +cache_hit_rate added, -note removed)
        let v2_jsonl = concat!(
            "{\"service\":\"ALPHA\",\"p99_ms\":2.4,\"cache_hit_rate\":0.91}\n",
            "{\"service\":\"BETA\",\"p99_ms\":1.8,\"cache_hit_rate\":0.88}\n",
            "{\"service\":\"GAMMA\",\"p99_ms\":2.1,\"cache_hit_rate\":0.95}\n"
        );
        let p_v2 = ingest_tabular_bytes_to_parquet(v2_jsonl.as_bytes(), None, 100, 5000)
            .await
            .unwrap();
        assert_eq!(p_v2.row_count, 3);

        // Keyed diff, unkeyed diff, and missing join-key error
        assert!(
            diff_parquet_bytes(&p_v1.parquet_bytes, &p_v2.parquet_bytes, &["missing".into()])
                .is_err()
        );
        let unkeyed = diff_parquet_bytes(&p_v1.parquet_bytes, &p_v2.parquet_bytes, &[]).unwrap();
        assert!(unkeyed["keyed_diff"].is_null());
        assert_eq!(unkeyed["added_columns"], json!(["cache_hit_rate"]));
        assert_eq!(unkeyed["removed_columns"], json!(["note"]));

        let keyed =
            diff_parquet_bytes(&p_v1.parquet_bytes, &p_v2.parquet_bytes, &["service".into()]).unwrap();
        assert_eq!(keyed["keyed_diff"]["added_keys"], json!(1));
        assert_eq!(keyed["keyed_diff"]["removed_keys"], json!(1));
        assert_eq!(keyed["keyed_diff"]["modified_keys"], json!(1));
        assert_eq!(keyed["keyed_diff"]["unchanged_keys"], json!(1));
        assert!(!keyed["numeric_shifts"].as_array().unwrap().is_empty());
    }

    #[tokio::test]
    async fn readonly_sql_sandbox_blocks_explain_analyze_copy_and_where_file_readers() {
        let dir = tempfile::tempdir().unwrap();
        let tdb = TablesDb::open(dir.path()).unwrap();
        let escape_file = dir.path().join("must_not_exist.csv");
        let copy_sql = format!(
            "EXPLAIN ANALYZE COPY (SELECT 1 AS a) TO '{}'",
            escape_file.display()
        );
        assert!(validate_readonly_sql(&copy_sql).is_err());
        assert!(execute_analytical_sql(&tdb, &[], &copy_sql, 10, 5000).await.is_err());
        assert!(!escape_file.exists());

        let explain_copy = format!(
            "EXPLAIN COPY (SELECT 1 AS a) TO '{}'",
            escape_file.display()
        );
        assert!(validate_readonly_sql(&explain_copy).is_err());
        assert!(validate_readonly_sql("EXPLAIN SELECT 1 AS a").is_ok());

        // View AST security also blocks read_parquet / read_csv inside WHERE & HAVING
        assert!(view_engine::validate_strict_view_query_sql(
            "SELECT id FROM t WHERE id IN (SELECT id FROM read_parquet('/tmp/x.parquet'))",
        )
        .is_err());
        assert!(view_engine::validate_strict_view_query_sql(
            "SELECT id FROM t GROUP BY id HAVING COUNT(*) > (SELECT COUNT(*) FROM read_csv('/tmp/x.csv'))",
        )
        .is_err());
    }

    #[tokio::test]
    async fn keyed_diff_rejects_duplicate_keys_and_explicit_sources_take_precedence_over_sqlite() {
        // 1. Keyed diff rejects duplicate join keys in left OR right inputs and handles delimiter chars cleanly
        let unique_pq = ingest_tabular_bytes_to_parquet(
            br#"[{"a":"x|y","b":"z","v":1},{"a":"x","b":"y|z","v":2}]"#,
            Some("json"),
            100,
            5000,
        )
        .await
        .unwrap();
        let unique_v2 = ingest_tabular_bytes_to_parquet(
            br#"[{"a":"x|y","b":"z","v":10},{"a":"x","b":"y|z","v":2}]"#,
            Some("json"),
            100,
            5000,
        )
        .await
        .unwrap();
        let diff_ok = diff_parquet_bytes(
            &unique_pq.parquet_bytes,
            &unique_v2.parquet_bytes,
            &["a".into(), "b".into()],
        )
        .unwrap();
        assert_eq!(diff_ok["keyed_diff"]["modified_keys"], json!(1));
        assert_eq!(diff_ok["keyed_diff"]["unchanged_keys"], json!(1));

        let dup_pq = ingest_tabular_bytes_to_parquet(
            br#"[{"a":"k1","b":"z","v":1},{"a":"k1","b":"z","v":2}]"#,
            Some("json"),
            100,
            5000,
        )
        .await
        .unwrap();
        let err_left = diff_parquet_bytes(
            &dup_pq.parquet_bytes,
            &unique_pq.parquet_bytes,
            &["a".into(), "b".into()],
        )
        .unwrap_err();
        assert!(err_left.to_string().contains("duplicate join key"));
        let err_right = diff_parquet_bytes(
            &unique_pq.parquet_bytes,
            &dup_pq.parquet_bytes,
            &["a".into(), "b".into()],
        )
        .unwrap_err();
        assert!(err_right.to_string().contains("duplicate join key"));

        // 2. Explicit AnalyticalTableSource named `crystallized_output` takes precedence over a SQLite table of the same name
        let dir = tempfile::tempdir().unwrap();
        let tdb = TablesDb::open(dir.path()).unwrap();
        tdb.create_table(
            "crystallized_output",
            &[kernel_store::tables_db::ColumnDef {
                name: "val".into(),
                col_type: "INTEGER".into(),
            }],
        )
        .unwrap();
        let mut r999 = serde_json::Map::new();
        r999.insert("val".into(), json!(999));
        tdb.upsert_rows("crystallized_output", &[r999]).unwrap();
        let pq_path = dir.path().join("mat.parquet");
        let mat_pq = ingest_tabular_bytes_to_parquet(
            br#"[{"val":42}]"#,
            Some("json"),
            100,
            5000,
        )
        .await
        .unwrap();
        std::fs::write(&pq_path, &mat_pq.parquet_bytes).unwrap();
        let src = AnalyticalTableSource {
            table_name: "crystallized_output".into(),
            asset_id: None,
            asset_uri: Some("data://ws/test/out".into()),
            title: "Materialized Output".into(),
            format: AnalyticalFormat::Parquet,
            location: pq_path.to_string_lossy().to_string(),
            source_kind: "local_fs".into(),
        };
        let res = execute_analytical_sql(&tdb, &[src.clone(), src], "SELECT val FROM crystallized_output", 10, 5000)
            .await
            .unwrap();
        assert_eq!(res.rows, vec![json!({"val": 42})]);
    }
}
