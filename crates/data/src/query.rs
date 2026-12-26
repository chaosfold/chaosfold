use crate::sql_guard::{
    arrow_cell_to_json, extract_referenced_sql_tables, readonly_sql_options, run_with_timeout,
    validate_readonly_sql, AnalyticalFormat, AnalyticalQueryResult, AnalyticalTableSource,
    MaterializedParquetOutput,
};
use anyhow::{anyhow, Result};
use datafusion::arrow::datatypes::Schema;
use datafusion::execution::runtime_env::RuntimeEnvBuilder;
use datafusion::parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use datafusion::parquet::arrow::ArrowWriter;
use datafusion::parquet::basic::Compression;
use datafusion::parquet::file::properties::WriterProperties;
use datafusion::prelude::*;
use futures_util::StreamExt;
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

pub const DEFAULT_QUERY_MEMORY_LIMIT_BYTES: usize = 256 * 1024 * 1024;

async fn register_external_source(ctx: &SessionContext, src: &AnalyticalTableSource) -> Result<bool> {
    let loc_path = Path::new(&src.location);
    if !loc_path.exists() {
        return Ok(false);
    }
    let reg_path = if loc_path.is_dir() && !src.location.ends_with('/') {
        format!("{}/", src.location)
    } else {
        src.location.clone()
    };
    let file_ext = loc_path
        .is_file()
        .then(|| {
            loc_path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| format!(".{}", e))
        })
        .flatten();
    match src.format {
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
    Ok(true)
}

async fn build_session_context(
    sources: &[AnalyticalTableSource],
    referenced_tables: &HashSet<String>,
    memory_limit_bytes: usize,
) -> Result<(SessionContext, Vec<String>)> {
    let runtime = RuntimeEnvBuilder::new()
        .with_memory_limit(memory_limit_bytes.max(1024), 1.0)
        .build_arc()?;
    let ctx = SessionContext::new_with_config_rt(SessionConfig::new(), runtime);
    let mut bound = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    for src in sources {
        let lower_name = src.table_name.to_ascii_lowercase();
        if !referenced_tables.contains(&lower_name) || seen.contains(&src.table_name) {
            continue;
        }
        if register_external_source(&ctx, src).await? {
            seen.insert(src.table_name.clone());
            bound.push(src.table_name.clone());
        }
    }

    bound.sort();
    Ok((ctx, bound))
}

/// Execute a strictly read-only analytical SQL query via embedded Apache DataFusion across
/// referenced local/managed/cached Parquet, CSV, TSV, and JSONL datasets.
pub async fn execute_analytical_sql(
    sources: &[AnalyticalTableSource],
    sql: &str,
    limit: usize,
    timeout_ms: u64,
) -> Result<AnalyticalQueryResult> {
    execute_analytical_sql_with_memory_limit(
        sources,
        sql,
        limit,
        timeout_ms,
        DEFAULT_QUERY_MEMORY_LIMIT_BYTES,
    )
    .await
}

/// Execute a strictly read-only analytical SQL query with an explicit DataFusion memory-pool cap.
pub async fn execute_analytical_sql_with_memory_limit(
    sources: &[AnalyticalTableSource],
    sql: &str,
    limit: usize,
    timeout_ms: u64,
    memory_limit_bytes: usize,
) -> Result<AnalyticalQueryResult> {
    validate_readonly_sql(sql)?;
    let referenced = extract_referenced_sql_tables(sql)?;
    let cap = limit.clamp(1, 2000);

    let fut = async {
        let (ctx, bound_tables) =
            build_session_context(sources, &referenced, memory_limit_bytes).await?;
        let df = ctx.sql_with_options(sql, readonly_sql_options()).await?;
        let columns: Vec<String> = df.schema().fields().iter().map(|f| f.name().clone()).collect();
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
                    obj.insert(col_name.clone(), arrow_cell_to_json(batch.column(col_idx), row_idx));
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
    sources: &[AnalyticalTableSource],
    sql: &str,
    max_rows: usize,
    timeout_ms: u64,
) -> Result<MaterializedParquetOutput> {
    validate_readonly_sql(sql)?;
    let referenced = extract_referenced_sql_tables(sql)?;
    let cap = max_rows.clamp(1, 500_000);

    let fut = async {
        let (ctx, _) =
            build_session_context(sources, &referenced, DEFAULT_QUERY_MEMORY_LIMIT_BYTES).await?;
        let df = ctx.sql_with_options(sql, readonly_sql_options()).await?;
        let arrow_schema: Arc<Schema> = Arc::new(df.schema().as_arrow().clone());
        let columns: Vec<String> = arrow_schema.fields().iter().map(|f| f.name().clone()).collect();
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

/// Inspect Parquet footer metadata in O(footer) without scanning row groups, returning
/// `(row_count, column_names, schema_json)` matching `materialize_sql_to_parquet`.
pub fn inspect_parquet_bytes(bytes: &[u8]) -> Result<(usize, Vec<String>, Value)> {
    let builder = ParquetRecordBatchReaderBuilder::try_new(bytes::Bytes::copy_from_slice(bytes))?;
    let total_rows = builder.metadata().file_metadata().num_rows().max(0) as usize;
    let schema = builder.schema().clone();
    let columns: Vec<String> = schema.fields().iter().map(|f| f.name().clone()).collect();
    let schema_fields: Vec<Value> = schema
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
    let schema_json = json!({
        "format": "parquet",
        "compression": "zstd",
        "row_count": total_rows,
        "fields": schema_fields,
    });
    Ok((total_rows, columns, schema_json))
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
                obj.insert(col_name.clone(), arrow_cell_to_json(batch.column(col_idx), row_idx));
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
