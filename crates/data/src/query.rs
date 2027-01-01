use crate::sql_guard::{
    arrow_cell_to_json, extract_external_sql_tables, readonly_sql_options, run_with_timeout,
    validate_readonly_sql, AnalyticalFormat, AnalyticalQueryResult, AnalyticalTableSource,
    MaterializedParquetOutput,
};
use anyhow::{anyhow, Result};
use datafusion::arrow::datatypes::Schema;
use datafusion::datasource::file_format::json::JsonFormat;
use datafusion::datasource::file_format::FileFormat;
use datafusion::datasource::listing::{
    ListingOptions, ListingTable, ListingTableConfig, ListingTableUrl,
};
use datafusion::execution::runtime_env::RuntimeEnvBuilder;
use datafusion::execution::SessionStateBuilder;
use datafusion::object_store::ObjectStoreExt;
use datafusion::parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use datafusion::parquet::arrow::ArrowWriter;
use datafusion::parquet::basic::Compression;
use datafusion::parquet::file::properties::WriterProperties;
use datafusion::prelude::*;
use futures_util::StreamExt;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

pub const DEFAULT_QUERY_MEMORY_LIMIT_BYTES: usize = 256 * 1024 * 1024;

/// Sole authorized DataFusion `SessionContext` builder (`S3_01` / `ARCH-E041`):
/// disables `information_schema`, leaves URL-table resolution off, enforces a bounded
/// `RuntimeEnv` memory pool, and strips ALL default table functions (`range`,
/// `generate_series`, or future UDTFs) by construction.
pub(crate) fn build_sandboxed_session_context(memory_limit_bytes: usize) -> Result<SessionContext> {
    let runtime = RuntimeEnvBuilder::new()
        .with_memory_limit(memory_limit_bytes.max(1024), 1.0)
        .build_arc()?;
    let cfg = SessionConfig::new().with_information_schema(false);
    let state = SessionStateBuilder::new()
        .with_config(cfg)
        .with_runtime_env(runtime)
        .with_default_features()
        .with_table_functions(HashMap::new())
        .build();
    Ok(SessionContext::new_with_state(state))
}

const MAX_LOCAL_JSONL_DIR_DEPTH: usize = 16;
const MAX_LOCAL_JSONL_DIR_FILES: usize = 4_096;
const MAX_LOCAL_JSONL_DIR_ENTRIES: usize = 32_768;
const MAX_LOCAL_JSONL_PENDING_DIRS: usize = 4_096;
const MAX_JSONL_SCHEMA_INFER_RECORDS_PER_FILE: usize = 1_000;

fn collect_local_jsonl_dir_files(root: &Path) -> Result<Vec<std::path::PathBuf>> {
    collect_local_jsonl_dir_files_with_limits(
        root,
        MAX_LOCAL_JSONL_DIR_DEPTH,
        MAX_LOCAL_JSONL_DIR_FILES,
        MAX_LOCAL_JSONL_DIR_ENTRIES,
        MAX_LOCAL_JSONL_PENDING_DIRS,
    )
}

fn collect_local_jsonl_dir_files_with_limits(
    root: &Path,
    max_depth: usize,
    max_files: usize,
    max_entries: usize,
    max_pending_dirs: usize,
) -> Result<Vec<std::path::PathBuf>> {
    let mut files = Vec::new();
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    let mut visited_entries: usize = 0;
    while let Some((dir, depth)) = stack.pop() {
        let mut entries = Vec::new();
        for entry_res in std::fs::read_dir(&dir)? {
            if visited_entries >= max_entries {
                return Err(anyhow!(
                    "local JSONL/NDJSON directory '{}' exceeds maximum {} scanned entries",
                    root.display(),
                    max_entries
                ));
            }
            visited_entries += 1;
            entries.push(entry_res?.path());
        }
        entries.sort();
        for entry in entries {
            let meta = std::fs::symlink_metadata(&entry)?;
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                if depth >= max_depth {
                    return Err(anyhow!(
                        "local JSONL/NDJSON directory '{}' exceeds maximum nesting depth {}",
                        root.display(),
                        max_depth
                    ));
                }
                if stack.len() >= max_pending_dirs {
                    return Err(anyhow!(
                        "local JSONL/NDJSON directory '{}' exceeds maximum {} pending subdirectories",
                        root.display(),
                        max_pending_dirs
                    ));
                }
                stack.push((entry, depth + 1));
                continue;
            }
            if !meta.is_file() {
                continue;
            }
            let Some(ext) = entry.extension().and_then(|e| e.to_str()) else {
                continue;
            };
            if !ext.eq_ignore_ascii_case("jsonl") && !ext.eq_ignore_ascii_case("ndjson") {
                continue;
            }
            if files.len() >= max_files {
                return Err(anyhow!(
                    "local JSONL/NDJSON directory '{}' exceeds maximum {} files",
                    root.display(),
                    max_files
                ));
            }
            files.push(entry);
        }
    }
    files.sort();
    Ok(files)
}

async fn register_local_jsonl_files(
    ctx: &SessionContext,
    table_name: &str,
    files: &[std::path::PathBuf],
) -> Result<()> {
    let urls: Vec<ListingTableUrl> = files
        .iter()
        .map(|p| {
            let resolved = std::fs::canonicalize(p).or_else(|_| std::path::absolute(p))?;
            let file_url = url::Url::from_file_path(&resolved).map_err(|()| {
                anyhow!(
                    "cannot represent local JSONL/NDJSON path '{}' as file URL",
                    p.display()
                )
            })?;
            ListingTableUrl::try_new(file_url, None).map_err(|e| {
                anyhow!("invalid local JSONL/NDJSON path '{}': {e}", p.display())
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let state = ctx.state();
    let store = state.runtime_env().object_store(&urls[0])?;
    let format = Arc::new(
        JsonFormat::default()
            .with_schema_infer_max_rec(MAX_JSONL_SCHEMA_INFER_RECORDS_PER_FILE),
    );
    let mut per_file_schemas = Vec::with_capacity(urls.len());
    for url in &urls {
        let meta = store.head(url.prefix()).await?;
        let file_schema = format
            .infer_schema(&state, &store, std::slice::from_ref(&meta))
            .await?;
        per_file_schemas.push((*file_schema).clone());
    }
    let merged_schema = Arc::new(Schema::try_merge(per_file_schemas)?);
    let listing_opts = ListingOptions::new(format).with_file_extension("");
    let config = ListingTableConfig::new_with_multi_paths(urls)
        .with_listing_options(listing_opts)
        .with_schema(merged_schema);
    let table = ListingTable::try_new(config)?;
    ctx.register_table(table_name, Arc::new(table))?;
    Ok(())
}

/// Single semantic authority registering a local JSONL/NDJSON file or directory with literal
/// (non-glob) file URLs, case-insensitive `.jsonl`/`.ndjson` discovery, fail-closed traversal,
/// and full multi-file schema merging across all discovered files.
pub(crate) async fn register_local_jsonl_source(
    ctx: &SessionContext,
    table_name: &str,
    loc_path: &Path,
) -> Result<()> {
    if loc_path.is_dir() {
        let files = collect_local_jsonl_dir_files(loc_path)?;
        if files.is_empty() {
            return Err(anyhow!(
                "local JSONL/NDJSON directory '{}' contains no .jsonl or .ndjson files",
                loc_path.display()
            ));
        }
        register_local_jsonl_files(ctx, table_name, &files).await
    } else {
        register_local_jsonl_files(ctx, table_name, &[loc_path.to_path_buf()]).await
    }
}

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
            register_local_jsonl_source(ctx, &src.table_name, loc_path).await?;
        }
    }
    Ok(true)
}

async fn build_session_context(
    sources: &[AnalyticalTableSource],
    referenced_tables: &HashSet<String>,
    memory_limit_bytes: usize,
) -> Result<(SessionContext, Vec<String>)> {
    let ctx = build_sandboxed_session_context(memory_limit_bytes)?;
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
    let referenced = extract_external_sql_tables(sql)?;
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
    let referenced = extract_external_sql_tables(sql)?;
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

#[cfg(test)]
mod s3_01_sandbox_tests {
    use super::*;

    #[tokio::test]
    async fn sandboxed_session_context_strips_udtfs_and_information_schema() {
        let ctx = build_sandboxed_session_context(DEFAULT_QUERY_MEMORY_LIMIT_BYTES).unwrap();
        assert!(
            ctx.state().table_functions().is_empty(),
            "S3_01: sandboxed DataFusion SessionContext must register zero default table functions"
        );
        assert!(
            !ctx.state().config_options().catalog.information_schema,
            "S3_01: information_schema must be disabled"
        );
        assert!(
            ctx.sql("SELECT * FROM range(5)").await.is_err(),
            "range() UDTF must fail even if invoked directly on sandboxed SessionContext"
        );
        assert!(
            ctx.sql("SELECT * FROM generate_series(1, 5)").await.is_err(),
            "generate_series() UDTF must fail even if invoked directly on sandboxed SessionContext"
        );
        assert!(
            ctx.sql("SELECT * FROM information_schema.tables").await.is_err(),
            "information_schema must not be queryable"
        );
    }

    #[tokio::test]
    async fn local_jsonl_directory_supports_ndjson_only_jsonl_only_and_mixed_siblings() {
        let dir = tempfile::tempdir().unwrap();
        let nd_only = dir.path().join("nd_only");
        let jl_only = dir.path().join("jl_only");
        let mixed = dir.path().join("mixed");
        std::fs::create_dir_all(&nd_only).unwrap();
        std::fs::create_dir_all(&jl_only).unwrap();
        std::fs::create_dir_all(&mixed).unwrap();

        std::fs::write(
            nd_only.join("part1.ndjson"),
            "{\"service\":\"api\",\"p99_ms\":42}\n{\"service\":\"auth\",\"p99_ms\":18}\n",
        )
        .unwrap();
        std::fs::write(nd_only.join("notes.txt"), "not jsonl\n").unwrap();

        std::fs::write(
            jl_only.join("part1.jsonl"),
            "{\"service\":\"edge\",\"p99_ms\":12}\n",
        )
        .unwrap();

        std::fs::write(
            mixed.join("a.jsonl"),
            "{\"service\":\"checkout\",\"p99_ms\":55}\n",
        )
        .unwrap();
        std::fs::write(
            mixed.join("b.ndjson"),
            "{\"service\":\"billing\",\"p99_ms\":61}\n",
        )
        .unwrap();
        std::fs::write(mixed.join("ignore.txt"), "ignored\n").unwrap();

        let mk_src = |name: &str, p: &std::path::Path| AnalyticalTableSource {
            table_name: name.into(),
            asset_id: None,
            asset_uri: None,
            title: name.into(),
            format: AnalyticalFormat::Jsonl,
            location: p.to_string_lossy().to_string(),
            source_kind: "local_fs".into(),
            publication_id: None,
            content_hash: None,
            narrowed_subpath: false,
        };

        let sources = vec![
            mk_src("nd_tbl", &nd_only),
            mk_src("jl_tbl", &jl_only),
            mk_src("mixed_tbl", &mixed),
        ];

        let r_nd = execute_analytical_sql(&sources, "SELECT service, p99_ms FROM nd_tbl ORDER BY service", 20, 5_000)
            .await
            .unwrap();
        assert_eq!(r_nd.row_count, 2);
        assert_eq!(r_nd.rows[0]["service"], "api");
        assert_eq!(r_nd.rows[1]["service"], "auth");

        let r_jl = execute_analytical_sql(&sources, "SELECT service, p99_ms FROM jl_tbl", 20, 5_000)
            .await
            .unwrap();
        assert_eq!(r_jl.row_count, 1);
        assert_eq!(r_jl.rows[0]["service"], "edge");

        let r_mix = execute_analytical_sql(
            &sources,
            "SELECT service, p99_ms FROM mixed_tbl ORDER BY service",
            20,
            5_000,
        )
        .await
        .unwrap();
        assert_eq!(r_mix.row_count, 2);
        assert_eq!(r_mix.rows[0]["service"], "billing");
        assert_eq!(r_mix.rows[1]["service"], "checkout");
    }

    #[tokio::test]
    async fn local_jsonl_directory_merges_schemas_handles_case_glob_chars_and_depth_limit() {
        let dir = tempfile::tempdir().unwrap();
        let mk_src = |name: &str, p: &std::path::Path| AnalyticalTableSource {
            table_name: name.into(),
            asset_id: None,
            asset_uri: None,
            title: name.into(),
            format: AnalyticalFormat::Jsonl,
            location: p.to_string_lossy().to_string(),
            source_kind: "local_fs".into(),
            publication_id: None,
            content_hash: None,
            narrowed_subpath: false,
        };

        // 1. Mixed casing (.ndjson + .NDJSON + nested .JSONL) — all discovered files participate.
        let casing = dir.path().join("casing");
        std::fs::create_dir_all(casing.join("sub")).unwrap();
        std::fs::write(casing.join("a.ndjson"), "{\"id\":1}\n").unwrap();
        std::fs::write(casing.join("b.NDJSON"), "{\"id\":2}\n").unwrap();
        std::fs::write(casing.join("sub/c.JSONL"), "{\"id\":3}\n").unwrap();
        let r_case = execute_analytical_sql(
            &[mk_src("case_tbl", &casing)],
            "SELECT id FROM case_tbl ORDER BY id",
            20,
            5_000,
        )
        .await
        .unwrap();
        assert_eq!(r_case.row_count, 3);
        assert_eq!(r_case.rows[0]["id"], json!(1));
        assert_eq!(r_case.rows[1]["id"], json!(2));
        assert_eq!(r_case.rows[2]["id"], json!(3));

        // 2. Empty first file + schema evolution in later file (must infer across ALL files, not only files[0]).
        let evolved = dir.path().join("evolved");
        std::fs::create_dir_all(&evolved).unwrap();
        std::fs::write(evolved.join("00_empty.jsonl"), "").unwrap();
        std::fs::write(evolved.join("01_base.jsonl"), "{\"id\":1}\n").unwrap();
        std::fs::write(evolved.join("02_extra.ndjson"), "{\"id\":2,\"amount\":42}\n").unwrap();
        let r_ev = execute_analytical_sql(
            &[mk_src("ev_tbl", &evolved)],
            "SELECT id, amount FROM ev_tbl ORDER BY id",
            20,
            5_000,
        )
        .await
        .unwrap();
        assert_eq!(r_ev.row_count, 2);
        assert_eq!(r_ev.rows[0]["id"], json!(1));
        assert_eq!(r_ev.rows[0]["amount"], Value::Null);
        assert_eq!(r_ev.rows[1]["id"], json!(2));
        assert_eq!(r_ev.rows[1]["amount"], json!(42));

        // 3. Literal filenames containing glob/URL metacharacters (`[`, `]`, `?`, `*`, `%`, `#`, spaces)
        // must NOT be interpreted as globs or double-decoded.
        let globs = dir.path().join("globs");
        std::fs::create_dir_all(&globs).unwrap();
        std::fs::write(globs.join("export[2026].jsonl"), "{\"id\":10}\n").unwrap();
        std::fs::write(globs.join("draft[1.ndjson"), "{\"id\":20}\n").unwrap();
        std::fs::write(globs.join("a?.jsonl"), "{\"id\":30}\n").unwrap();
        std::fs::write(globs.join("a1.jsonl"), "{\"id\":40}\n").unwrap();
        std::fs::write(globs.join("part 1.ndjson"), "{\"id\":50}\n").unwrap();
        std::fs::write(globs.join("part%201.ndjson"), "{\"id\":60}\n").unwrap();
        std::fs::write(globs.join("hash#1.jsonl"), "{\"id\":70}\n").unwrap();
        std::fs::write(globs.join("hash%231.jsonl"), "{\"id\":80}\n").unwrap();
        std::fs::write(globs.join("star*1.ndjson"), "{\"id\":90}\n").unwrap();
        let r_glob = execute_analytical_sql(
            &[mk_src("glob_tbl", &globs)],
            "SELECT id FROM glob_tbl ORDER BY id",
            20,
            5_000,
        )
        .await
        .unwrap();
        let got_ids: Vec<i64> = r_glob
            .rows
            .iter()
            .map(|r| r["id"].as_i64().unwrap())
            .collect();
        assert_eq!(
            got_ids,
            vec![10, 20, 30, 40, 50, 60, 70, 80, 90],
            "glob/URL metacharacters must not skip, collide, or duplicate files"
        );

        // 4. Single file with brackets and uppercase extension works identically.
        let single_file = dir.path().join("single[1].NDJSON");
        std::fs::write(&single_file, "{\"id\":99}\n").unwrap();
        let r_single = execute_analytical_sql(
            &[mk_src("single_tbl", &single_file)],
            "SELECT id FROM single_tbl",
            20,
            5_000,
        )
        .await
        .unwrap();
        assert_eq!(r_single.row_count, 1);
        assert_eq!(r_single.rows[0]["id"], json!(99));

        // 5. Directory exceeding MAX_LOCAL_JSONL_DIR_DEPTH fails explicitly instead of silently omitting partitions.
        let deep = dir.path().join("deep");
        let mut cursor = deep.clone();
        std::fs::create_dir_all(&cursor).unwrap();
        std::fs::write(cursor.join("root.jsonl"), "{\"id\":1}\n").unwrap();
        for i in 0..=MAX_LOCAL_JSONL_DIR_DEPTH {
            cursor = cursor.join(format!("d{i}"));
            std::fs::create_dir_all(&cursor).unwrap();
        }
        std::fs::write(cursor.join("leaf.ndjson"), "{\"id\":2}\n").unwrap();
        let deep_err = execute_analytical_sql(
            &[mk_src("deep_tbl", &deep)],
            "SELECT COUNT(*) AS c FROM deep_tbl",
            20,
            5_000,
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(
            deep_err.contains("maximum nesting depth"),
            "depth limit must fail closed, got: {deep_err}"
        );

        // 6. Empty JSONL directory fails explicitly.
        let empty_dir = dir.path().join("empty_dir");
        std::fs::create_dir_all(&empty_dir).unwrap();
        std::fs::write(empty_dir.join("readme.txt"), "not jsonl\n").unwrap();
        let empty_err = execute_analytical_sql(
            &[mk_src("empty_tbl", &empty_dir)],
            "SELECT * FROM empty_tbl",
            20,
            5_000,
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(
            empty_err.contains("contains no .jsonl or .ndjson files"),
            "empty JSONL dir must fail explicitly, got: {empty_err}"
        );

        // 7. Incompatible schemas across files fail explicitly.
        let bad_schema = dir.path().join("bad_schema");
        std::fs::create_dir_all(&bad_schema).unwrap();
        std::fs::write(bad_schema.join("a.jsonl"), "{\"id\":1}\n").unwrap();
        std::fs::write(bad_schema.join("b.ndjson"), "{\"id\":{\"nested\":true}}\n").unwrap();
        assert!(
            execute_analytical_sql(
                &[mk_src("bad_tbl", &bad_schema)],
                "SELECT id FROM bad_tbl",
                20,
                5_000,
            )
            .await
            .is_err()
        );

        // 8. Total scanned entries and pending subdirectory queue bounds fail closed before sorting.
        let wide_dir = dir.path().join("wide_dir");
        std::fs::create_dir_all(&wide_dir).unwrap();
        for i in 0..4 {
            std::fs::create_dir_all(wide_dir.join(format!("sub_{i}"))).unwrap();
        }
        let entries_err = collect_local_jsonl_dir_files_with_limits(&wide_dir, 4, 10, 3, 10)
            .unwrap_err()
            .to_string();
        assert!(entries_err.contains("scanned entries"), "got: {entries_err}");
        let pending_err = collect_local_jsonl_dir_files_with_limits(&wide_dir, 4, 10, 10, 2)
            .unwrap_err()
            .to_string();
        assert!(pending_err.contains("pending subdirectories"), "got: {pending_err}");
    }
}
