use crate::sql_guard::{
    arrow_cell_numeric_f64, arrow_cell_to_json, arrow_cell_to_json_strict, canonical_cell_token,
    is_decimal_dtype, readonly_sql_options, run_with_timeout, MaterializedParquetOutput,
    PreservedDecimalType,
};
use anyhow::{anyhow, Result};
use datafusion::arrow::array::RecordBatchReader;
use datafusion::arrow::datatypes::{DataType, Field, Schema};
use datafusion::parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use datafusion::parquet::arrow::{ArrowWriter, ProjectionMask};
use datafusion::parquet::basic::Compression;
use datafusion::parquet::file::properties::WriterProperties;
use datafusion::prelude::*;
use futures_util::StreamExt;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

struct TempIngestFile(std::path::PathBuf);
impl Drop for TempIngestFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn detect_ingest_format(raw_bytes: &[u8], format_hint: Option<&str>) -> Result<&'static str> {
    let hint = format_hint
        .map(|s| s.trim().trim_start_matches('.').to_ascii_lowercase())
        .unwrap_or_default();
    if raw_bytes.starts_with(b"PAR1") || hint == "parquet" {
        Ok("parquet")
    } else if hint == "csv" {
        Ok("csv")
    } else if hint == "tsv" {
        Ok("tsv")
    } else if matches!(hint.as_str(), "jsonl" | "ndjson" | "json") {
        Ok("json")
    } else {
        let Ok(raw_str) = std::str::from_utf8(raw_bytes) else {
            return Err(anyhow!(
                "binary payload is not Parquet and no --format was specified"
            ));
        };
        let trimmed = raw_str.trim_start();
        if trimmed.starts_with('[') || trimmed.starts_with('{') {
            Ok("json")
        } else if trimmed.lines().next().is_some_and(|l| l.contains('\t')) {
            Ok("tsv")
        } else {
            Ok("csv")
        }
    }
}

fn normalize_json_array_to_jsonl(raw_bytes: &[u8]) -> Result<Option<Vec<u8>>> {
    let trimmed = match std::str::from_utf8(raw_bytes) {
        Ok(s) => s.trim(),
        Err(e) => return Err(anyhow!("invalid UTF-8 in JSON payload: {}", e)),
    };
    if !trimmed.starts_with('[') {
        return Ok(None);
    }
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
    Ok(Some(out))
}

async fn register_json_ingest_source(
    ctx: &SessionContext,
    tmp_path: &str,
    decimal_cols: &BTreeMap<String, PreservedDecimalType>,
) -> Result<()> {
    let base_opts = JsonReadOptions::default().file_extension(".jsonl");
    if decimal_cols.is_empty() {
        ctx.register_json("ingest_src", tmp_path, base_opts).await?;
        return Ok(());
    }
    let probed = ctx.read_json(tmp_path, base_opts).await?;
    let inferred = probed.schema().as_arrow().clone();
    let patched_fields: Vec<Field> = inferred
        .fields()
        .iter()
        .map(|f| match decimal_cols.get(f.name()) {
            Some(PreservedDecimalType::Decimal128 { precision, scale }) => {
                Field::new(f.name(), DataType::Decimal128(*precision, *scale), true)
            }
            Some(PreservedDecimalType::Decimal256 { precision, scale }) => {
                Field::new(f.name(), DataType::Decimal256(*precision, *scale), true)
            }
            None => f.as_ref().clone(),
        })
        .collect();
    let patched_schema = Schema::new(patched_fields);
    let final_opts = JsonReadOptions::default()
        .file_extension(".jsonl")
        .schema(&patched_schema);
    ctx.register_json("ingest_src", tmp_path, final_opts).await?;
    Ok(())
}

async fn register_ingest_source(
    ctx: &SessionContext,
    eff_fmt: &str,
    tmp_path: &str,
    decimal_cols: &BTreeMap<String, PreservedDecimalType>,
) -> Result<()> {
    match eff_fmt {
        "parquet" => {
            ctx.register_parquet("ingest_src", tmp_path, ParquetReadOptions::default())
                .await?;
        }
        "csv" | "tsv" => {
            let delim = if eff_fmt == "tsv" { b'\t' } else { b',' };
            let ext = if eff_fmt == "tsv" { ".tsv" } else { ".csv" };
            let probe_opts = CsvReadOptions::new()
                .has_header(true)
                .delimiter(delim)
                .file_extension(ext);
            let probed = ctx.read_csv(tmp_path, probe_opts).await?;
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
            ctx.register_csv("ingest_src", tmp_path, final_opts).await?;
        }
        _ => {
            register_json_ingest_source(ctx, tmp_path, decimal_cols).await?;
        }
    }
    Ok(())
}

fn build_ingest_schema_fields(
    arrow_schema: &Schema,
    null_counts: &[usize],
    num_mins: &[Option<f64>],
    num_maxs: &[Option<f64>],
) -> Vec<Value> {
    arrow_schema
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
        .collect()
}

async fn stream_ingest_to_parquet(
    ctx: &SessionContext,
    eff_fmt: &str,
    cap: usize,
) -> Result<MaterializedParquetOutput> {
    let df = ctx
        .sql_with_options("SELECT * FROM ingest_src", readonly_sql_options())
        .await?;
    let arrow_schema = Arc::new(df.schema().as_arrow().clone());
    let columns: Vec<String> = arrow_schema.fields().iter().map(|f| f.name().clone()).collect();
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
                let col = batch.column(c);
                if col.is_null(r) {
                    null_counts[c] += 1;
                    continue;
                }
                let cell = arrow_cell_to_json(col, r);
                if let Some(v) = arrow_cell_numeric_f64(arrow_schema.field(c).data_type(), &cell) {
                    num_mins[c] = Some(num_mins[c].map_or(v, |m| m.min(v)));
                    num_maxs[c] = Some(num_maxs[c].map_or(v, |m| m.max(v)));
                }
            }
        }
        total_rows += batch.num_rows();
        writer.write(&batch)?;
    }
    writer.close()?;

    let schema_fields = build_ingest_schema_fields(&arrow_schema, &null_counts, &num_mins, &num_maxs);
    let blake3_hash = blake3::hash(&buf).to_hex().to_string();
    Ok(MaterializedParquetOutput {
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
}

/// Normalize raw tabular input (`parquet`, `csv`, `tsv`, `jsonl`/`ndjson`, or JSON row array `[{...}]`)
/// into ZSTD-compressed Apache Parquet bytes while extracting per-column summary statistics (`null_count`, `min`, `max`).
pub async fn ingest_tabular_bytes_to_parquet(
    raw_bytes: &[u8],
    format_hint: Option<&str>,
    max_rows: usize,
    timeout_ms: u64,
) -> Result<MaterializedParquetOutput> {
    let empty_decimals = BTreeMap::new();
    ingest_tabular_with_decimal_schema(raw_bytes, format_hint, &empty_decimals, max_rows, timeout_ms)
        .await
}

/// Normalize JSONL bytes into ZSTD-compressed Apache Parquet while preserving declared Arrow
/// `Decimal128(p,s)` / `Decimal256(p,s)` column types BEFORE `arrow-json` schema inference runs.
pub async fn ingest_jsonl_bytes_preserving_decimals(
    raw_bytes: &[u8],
    decimal_cols: &BTreeMap<String, PreservedDecimalType>,
    max_rows: usize,
    timeout_ms: u64,
) -> Result<MaterializedParquetOutput> {
    ingest_tabular_with_decimal_schema(raw_bytes, Some("jsonl"), decimal_cols, max_rows, timeout_ms)
        .await
}

async fn ingest_tabular_with_decimal_schema(
    raw_bytes: &[u8],
    format_hint: Option<&str>,
    decimal_cols: &BTreeMap<String, PreservedDecimalType>,
    max_rows: usize,
    timeout_ms: u64,
) -> Result<MaterializedParquetOutput> {
    if raw_bytes.is_empty() {
        return Err(anyhow!("tabular payload is empty"));
    }
    let eff_fmt = detect_ingest_format(raw_bytes, format_hint)?;
    let normalized_jsonl = if eff_fmt == "json" {
        normalize_json_array_to_jsonl(raw_bytes)?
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
        let ctx = crate::query::build_sandboxed_session_context(
            crate::DEFAULT_QUERY_MEMORY_LIMIT_BYTES,
        )?;
        register_ingest_source(&ctx, eff_fmt, &tmp_path_str, decimal_cols).await?;
        stream_ingest_to_parquet(&ctx, eff_fmt, cap).await
    };
    run_with_timeout(timeout_ms, "tabular parquet ingestion", Box::pin(fut)).await
}

/// Extract all `Decimal128(p,s)` and `Decimal256(p,s)` column declarations from Parquet metadata.
pub fn extract_parquet_decimal_types(bytes: &[u8]) -> Result<BTreeMap<String, PreservedDecimalType>> {
    let builder = ParquetRecordBatchReaderBuilder::try_new(bytes::Bytes::copy_from_slice(bytes))?;
    let mut out = BTreeMap::new();
    for field in builder.schema().fields() {
        match field.data_type() {
            DataType::Decimal128(precision, scale) => {
                out.insert(
                    field.name().clone(),
                    PreservedDecimalType::Decimal128 {
                        precision: *precision,
                        scale: *scale,
                    },
                );
            }
            DataType::Decimal256(precision, scale) => {
                out.insert(
                    field.name().clone(),
                    PreservedDecimalType::Decimal256 {
                        precision: *precision,
                        scale: *scale,
                    },
                );
            }
            _ => {}
        }
    }
    Ok(out)
}

fn widen_decimal_types(a: PreservedDecimalType, b: PreservedDecimalType) -> PreservedDecimalType {
    let (a_256, pa, sa) = match a {
        PreservedDecimalType::Decimal128 { precision, scale } => (false, precision, scale),
        PreservedDecimalType::Decimal256 { precision, scale } => (true, precision, scale),
    };
    let (b_256, pb, sb) = match b {
        PreservedDecimalType::Decimal128 { precision, scale } => (false, precision, scale),
        PreservedDecimalType::Decimal256 { precision, scale } => (true, precision, scale),
    };
    let scale = sa.max(sb);
    let int_digits = (i16::from(pa) - i16::from(sa)).max(i16::from(pb) - i16::from(sb));
    let prec = (int_digits + i16::from(scale)).max(1);
    if a_256 || b_256 || prec > 38 {
        PreservedDecimalType::Decimal256 {
            precision: prec.min(76) as u8,
            scale,
        }
    } else {
        PreservedDecimalType::Decimal128 {
            precision: prec as u8,
            scale,
        }
    }
}

/// Merge existing and incoming Parquet Decimal column maps, widening `(precision, scale)` if both
/// declare the same column with compatible decimal types.
pub fn merge_preserved_decimal_types(
    base: &BTreeMap<String, PreservedDecimalType>,
    incoming: &BTreeMap<String, PreservedDecimalType>,
) -> BTreeMap<String, PreservedDecimalType> {
    let mut out = base.clone();
    for (col, inc_ty) in incoming {
        out.entry(col.clone())
            .and_modify(|cur| *cur = widen_decimal_types(*cur, *inc_ty))
            .or_insert(*inc_ty);
    }
    out
}

/// Verify directly against materialized Parquet rows that `pk_cols` all exist as scalar columns,
/// contain zero nulls, and form a unique composite key across every row.
pub fn parquet_satisfies_pk(bytes: &[u8], pk_cols: &[String], max_rows: usize) -> Result<bool> {
    if pk_cols.is_empty() {
        return Ok(false);
    }
    let cap = max_rows.clamp(1, 500_000);
    let builder = ParquetRecordBatchReaderBuilder::try_new(bytes::Bytes::copy_from_slice(bytes))?;
    let total_rows = builder.metadata().file_metadata().num_rows().max(0) as usize;
    if total_rows > cap {
        return Ok(false);
    }
    let schema = builder.schema().clone();
    let mut indices = Vec::with_capacity(pk_cols.len());
    let mut is_decimal_flags = Vec::with_capacity(pk_cols.len());
    for pk in pk_cols {
        let Ok(idx) = schema.index_of(pk) else {
            return Ok(false);
        };
        let dt = schema.field(idx).data_type();
        if dt.is_nested() || (matches!(dt, DataType::Null) && total_rows > 0) {
            return Ok(false);
        }
        indices.push(idx);
        is_decimal_flags.push(is_decimal_dtype(dt));
    }
    let mask = ProjectionMask::roots(builder.parquet_schema(), indices.iter().copied());
    let reader = builder.with_projection(mask).with_batch_size(4096).build()?;
    let proj_schema = reader.schema();
    let proj_pos: Vec<usize> = pk_cols
        .iter()
        .map(|pk| proj_schema.index_of(pk).expect("projected pk column"))
        .collect();
    let mut seen: HashSet<Vec<String>> = HashSet::with_capacity(total_rows);
    let mut rows_checked = 0usize;
    for batch_res in reader {
        let batch = batch_res?;
        rows_checked += batch.num_rows();
        for r in 0..batch.num_rows() {
            let mut key = Vec::with_capacity(proj_pos.len());
            for (i, &c) in proj_pos.iter().enumerate() {
                let val = arrow_cell_to_json(batch.column(c), r);
                if val.is_null() {
                    return Ok(false);
                }
                key.push(canonical_cell_token(&val, is_decimal_flags[i]));
            }
            if !seen.insert(key) {
                return Ok(false);
            }
        }
    }
    Ok(rows_checked == total_rows)
}

/// Reject nested Arrow columns (`List`, `Struct`, `Map`, etc.) and raw binary columns before
/// JSON-roundtrip `--pk` merge so complex/binary Parquet types are never silently downgraded to `Utf8`.
pub fn ensure_scalar_parquet_schema(bytes: &[u8]) -> Result<Option<String>> {
    let builder = ParquetRecordBatchReaderBuilder::try_new(bytes::Bytes::copy_from_slice(bytes))?;
    for field in builder.schema().fields() {
        let dt = field.data_type();
        if dt.is_nested() {
            return Ok(Some(format!(
                "--pk merge only supports scalar columns; column '{}' has nested type {}. Rewrite the dataset without --pk instead.",
                field.name(),
                dt
            )));
        }
        if matches!(
            dt,
            DataType::Binary
                | DataType::LargeBinary
                | DataType::FixedSizeBinary(_)
                | DataType::BinaryView
        ) {
            return Ok(Some(format!(
                "--pk merge cannot losslessly round-trip binary column '{}' ({}); rewrite the dataset without --pk instead.",
                field.name(),
                dt
            )));
        }
    }
    Ok(None)
}

/// Decode all scalar rows from Parquet bytes for `--pk` merge, failing closed if the Parquet
/// input exceeds `max_rows` (never silently truncating trailing rows) or contains non-finite
/// floating-point values (`NaN`, `±Inf`) that cannot round-trip losslessly through JSON (`P1-06`).
pub fn decode_scalar_parquet_rows(
    bytes: &[u8],
    max_rows: usize,
) -> Result<std::result::Result<(Vec<String>, Vec<Map<String, Value>>), String>> {
    if let Some(nested_msg) = ensure_scalar_parquet_schema(bytes)? {
        return Ok(Err(nested_msg));
    }
    let cap = max_rows.clamp(1, 500_000);
    let builder = ParquetRecordBatchReaderBuilder::try_new(bytes::Bytes::copy_from_slice(bytes))?;
    let meta_rows = builder.metadata().file_metadata().num_rows();
    if meta_rows > cap as i64 {
        return Ok(Err(format!(
            "Parquet input has {} rows, exceeding the --pk merge limit of {} rows; filter or aggregate the dataset before merging",
            meta_rows, cap
        )));
    }
    let schema = builder.schema().clone();
    let columns: Vec<String> = schema.fields().iter().map(|f| f.name().clone()).collect();
    let reader = builder.with_batch_size(4096).with_limit(cap + 1).build()?;
    let mut rows = Vec::new();
    for batch_res in reader {
        let batch = batch_res?;
        for r in 0..batch.num_rows() {
            let global_row_idx = rows.len();
            if global_row_idx >= cap {
                return Ok(Err(format!(
                    "Parquet input exceeded the --pk merge limit of {} rows; filter or aggregate the dataset before merging",
                    cap
                )));
            }
            let mut obj = Map::with_capacity(columns.len());
            for (c, col_name) in columns.iter().enumerate() {
                match arrow_cell_to_json_strict(batch.column(c), col_name, r, global_row_idx) {
                    Ok(v) => {
                        obj.insert(col_name.clone(), v);
                    }
                    Err(msg) => return Ok(Err(msg)),
                }
            }
            rows.push(obj);
        }
    }
    Ok(Ok((columns, rows)))
}

/// Decode all rows (up to `max_rows`) from Parquet bytes into `Map<String, Value>` records + column names.
pub fn decode_parquet_rows(
    bytes: &[u8],
    max_rows: usize,
) -> Result<(Vec<String>, Vec<Map<String, Value>>)> {
    let (schema, rows) = decode_parquet_rows_with_schema(bytes, max_rows)?;
    let columns: Vec<String> = schema.fields().iter().map(|f| f.name().clone()).collect();
    Ok((columns, rows))
}

pub(crate) fn decode_parquet_rows_with_schema(
    bytes: &[u8],
    max_rows: usize,
) -> Result<(Arc<Schema>, Vec<Map<String, Value>>)> {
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
    Ok((schema, rows))
}
