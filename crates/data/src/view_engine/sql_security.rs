use super::{ViewInputSource, ViewSourceData};
use crate::AnalyticalFormat;
use anyhow::Result;
use bytes::Bytes;
use datafusion::execution::object_store::ObjectStoreUrl;
use datafusion::object_store::memory::InMemory;
use datafusion::object_store::path::Path as ObjectPath;
use datafusion::object_store::{ObjectStore, ObjectStoreExt, PutPayload};
use datafusion::prelude::{CsvReadOptions, ParquetReadOptions, SessionContext};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Strictly allow only a single `SELECT` / `WITH` query, blocking DDL/DML, `EXPLAIN`,
/// non-SELECT set expressions, UDTFs, external file-path table names, system catalogs, and
/// external file reader functions across all nested subqueries (`S3_01`).
pub fn validate_strict_view_query_sql(sql: &str) -> Result<(), String> {
    crate::sql_guard::validate_strict_select_sql(sql)
}

async fn register_view_file_source(
    ctx: &SessionContext,
    alias: &str,
    path: &Path,
    format: &AnalyticalFormat,
) -> Result<()> {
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
            ctx.register_parquet(alias, &reg_path, opts).await?;
        }
        AnalyticalFormat::Csv => {
            let ext = file_ext.as_deref().unwrap_or(".csv");
            let opts = CsvReadOptions::new().has_header(true).file_extension(ext);
            ctx.register_csv(alias, &reg_path, opts).await?;
        }
        AnalyticalFormat::Tsv => {
            let ext = file_ext.as_deref().unwrap_or(".tsv");
            let opts = CsvReadOptions::new()
                .has_header(true)
                .delimiter(b'\t')
                .file_extension(ext);
            ctx.register_csv(alias, &reg_path, opts).await?;
        }
        AnalyticalFormat::Jsonl => {
            crate::query::register_local_jsonl_source(ctx, alias, path).await?;
        }
    }
    Ok(())
}

const MEMORY_VIEW_STORE_URL: &str = "memory://view-inputs";

enum PreparedSourceEntry {
    MemoryParquet {
        alias: String,
        url: String,
    },
    File {
        alias: String,
        path: PathBuf,
        format: AnalyticalFormat,
    },
}

/// Shared, zero-disk-staging backing store for `ViewInputSource`s across schema check and
/// per-query execution (`S3_07`). In-memory Parquet inputs are stored once as shared `Bytes`
/// inside an `InMemory` object store so DataFusion streams row groups lazily under its
/// bounded `MemoryPool` instead of eagerly decoding everything into an unbounded `MemTable`.
pub(super) struct PreparedViewSources {
    mem_store: Option<Arc<InMemory>>,
    entries: Vec<PreparedSourceEntry>,
}

impl PreparedViewSources {
    pub(super) async fn prepare(sources: &[ViewInputSource]) -> Result<Self> {
        let mut mem_store: Option<Arc<InMemory>> = None;
        let mut entries = Vec::with_capacity(sources.len());
        for (idx, src) in sources.iter().enumerate() {
            match &src.data {
                ViewSourceData::ParquetBytes(raw) => {
                    let store = mem_store.get_or_insert_with(|| Arc::new(InMemory::new()));
                    let file_name = format!("src_{}.parquet", idx);
                    let obj_path = ObjectPath::from(file_name.as_str());
                    store
                        .put(&obj_path, PutPayload::from_bytes(Bytes::copy_from_slice(raw)))
                        .await?;
                    entries.push(PreparedSourceEntry::MemoryParquet {
                        alias: src.alias.clone(),
                        url: format!("{}/{}", MEMORY_VIEW_STORE_URL, file_name),
                    });
                }
                ViewSourceData::File { path, format } => {
                    entries.push(PreparedSourceEntry::File {
                        alias: src.alias.clone(),
                        path: path.clone(),
                        format: format.clone(),
                    });
                }
            }
        }
        Ok(Self { mem_store, entries })
    }
}

pub(super) async fn build_restricted_view_context_prepared(
    prepared: &PreparedViewSources,
) -> Result<SessionContext> {
    build_restricted_view_context_prepared_with_memory_limit(
        prepared,
        crate::DEFAULT_QUERY_MEMORY_LIMIT_BYTES,
    )
    .await
}

pub(super) async fn build_restricted_view_context_prepared_with_memory_limit(
    prepared: &PreparedViewSources,
    memory_limit_bytes: usize,
) -> Result<SessionContext> {
    let ctx = crate::query::build_sandboxed_session_context(memory_limit_bytes)?;
    if let Some(ref store) = prepared.mem_store {
        let store_url = ObjectStoreUrl::parse(MEMORY_VIEW_STORE_URL)?;
        let cloned: Arc<InMemory> = Arc::clone(store);
        let dyn_store: Arc<dyn ObjectStore> = cloned;
        ctx.register_object_store(store_url.as_ref(), dyn_store);
    }
    for entry in &prepared.entries {
        match entry {
            PreparedSourceEntry::MemoryParquet { alias, url } => {
                ctx.register_parquet(alias, url, ParquetReadOptions::default())
                    .await?;
            }
            PreparedSourceEntry::File {
                alias,
                path,
                format,
            } => {
                register_view_file_source(&ctx, alias, path, format).await?;
            }
        }
    }
    Ok(ctx)
}

#[cfg(test)]
async fn build_restricted_view_context_with_memory_limit(
    sources: &[ViewInputSource],
    memory_limit_bytes: usize,
) -> Result<SessionContext> {
    let prepared = PreparedViewSources::prepare(sources).await?;
    build_restricted_view_context_prepared_with_memory_limit(&prepared, memory_limit_bytes).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use datafusion::arrow::array::{Int64Array, StringArray};
    use datafusion::arrow::datatypes::{DataType, Field, Schema};
    use datafusion::arrow::record_batch::RecordBatch;
    use datafusion::parquet::arrow::ArrowWriter;

    #[tokio::test]
    async fn restricted_view_context_enforces_memory_pool_limit() {
        let schema = Arc::new(Schema::new(vec![
            Field::new("service", DataType::Utf8, false),
            Field::new("p99_ms", DataType::Int64, false),
            Field::new("payload", DataType::Utf8, false),
        ]));
        let n = 4_000usize;
        let services: Vec<String> = (0..n).map(|i| format!("svc-{:04}", i)).collect();
        let vals: Vec<i64> = (0..n).map(|i| (i % 500) as i64).collect();
        let payloads: Vec<String> = (0..n)
            .map(|i| format!("demo-lab-view-payload-{:06}-padding-abcdefgh", i))
            .collect();
        let batch = RecordBatch::try_new(
            schema.clone(),
            vec![
                Arc::new(StringArray::from(services)),
                Arc::new(Int64Array::from(vals)),
                Arc::new(StringArray::from(payloads)),
            ],
        )
        .unwrap();
        let mut buf = Vec::new();
        {
            let mut writer = ArrowWriter::try_new(&mut buf, schema, None).unwrap();
            writer.write(&batch).unwrap();
            writer.close().unwrap();
        }
        let sources = vec![ViewInputSource {
            alias: "metrics".into(),
            asset_uri: "data://demo-lab/metrics".into(),
            version: "v1".into(),
            blake3_hash: "0123456789abcdef".into(),
            data: ViewSourceData::ParquetBytes(buf),
        }];
        let tight = build_restricted_view_context_with_memory_limit(&sources, 16 * 1024)
            .await
            .unwrap();
        let df = tight
            .sql_with_options(
                "SELECT service, COUNT(*) AS c, MAX(payload) AS p FROM metrics GROUP BY service ORDER BY p DESC",
                crate::readonly_sql_options(),
            )
            .await
            .unwrap();
        let err = df.collect().await.unwrap_err().to_string().to_ascii_lowercase();
        assert!(
            err.contains("memory") || err.contains("resources exhausted"),
            "expected DataFusion memory-pool error, got: {}",
            err
        );
    }

    #[tokio::test]
    async fn restricted_view_context_supports_ndjson_and_mixed_jsonl_directories() {
        let dir = tempfile::tempdir().unwrap();
        let mixed = dir.path().join("events");
        std::fs::create_dir_all(&mixed).unwrap();
        std::fs::write(mixed.join("a.jsonl"), "{\"id\":1}\n").unwrap();
        std::fs::write(mixed.join("b[2].NDJSON"), "{\"id\":2,\"tag\":\"ok\"}\n").unwrap();

        let sources = vec![ViewInputSource {
            alias: "events".into(),
            asset_uri: "file:///events".into(),
            version: "local".into(),
            blake3_hash: "0123456789abcdef".into(),
            data: ViewSourceData::File {
                path: mixed,
                format: AnalyticalFormat::Jsonl,
            },
        }];
        let ctx = build_restricted_view_context_with_memory_limit(
            &sources,
            crate::DEFAULT_QUERY_MEMORY_LIMIT_BYTES,
        )
        .await
        .unwrap();
        let df = ctx
            .sql_with_options(
                "SELECT id, tag FROM events ORDER BY id",
                crate::readonly_sql_options(),
            )
            .await
            .unwrap();
        let batches = df.collect().await.unwrap();
        let total_rows: usize = batches.iter().map(|b| b.num_rows()).sum();
        assert_eq!(total_rows, 2);
    }
}
