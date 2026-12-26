use super::{ViewInputSource, ViewSourceData};
use crate::AnalyticalFormat;
use anyhow::Result;
use datafusion::catalog::MemTable;
use datafusion::execution::context::SessionConfig;
use datafusion::execution::runtime_env::RuntimeEnvBuilder;
use datafusion::parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use datafusion::prelude::{CsvReadOptions, JsonReadOptions, ParquetReadOptions, SessionContext};
use datafusion::sql::sqlparser::ast::{
    Query, SelectItem, SetExpr, Statement, TableFactor, TableWithJoins,
};
use datafusion::sql::sqlparser::dialect::GenericDialect;
use datafusion::sql::sqlparser::parser::Parser;
use std::path::Path;
use std::sync::Arc;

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
                if let SelectItem::UnnamedExpr(e) | SelectItem::ExprWithAlias { expr: e, .. } = item
                {
                    if expr_contains_forbidden_fn(&e.to_string()) {
                        return Err("External file reader functions (`read_parquet`, `read_csv`, `read_json`) are forbidden in `chaosfold view`.".into());
                    }
                }
            }
            for clause in [sel.selection.as_ref(), sel.having.as_ref()]
                .into_iter()
                .flatten()
            {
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
        TableFactor::NestedJoin {
            table_with_joins, ..
        } => inspect_table_with_joins_security(table_with_joins),
        _ => Err(
            "Unsupported SQL FROM clause factor; reference declared `inputs` aliases or subqueries."
                .into(),
        ),
    }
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
            let ext = file_ext.as_deref().unwrap_or(".jsonl");
            let opts = JsonReadOptions::default().file_extension(ext);
            ctx.register_json(alias, &reg_path, opts).await?;
        }
    }
    Ok(())
}

pub(super) async fn build_restricted_view_context(
    sources: &[ViewInputSource],
) -> Result<SessionContext> {
    build_restricted_view_context_with_memory_limit(sources, crate::DEFAULT_QUERY_MEMORY_LIMIT_BYTES)
        .await
}

pub(super) async fn build_restricted_view_context_with_memory_limit(
    sources: &[ViewInputSource],
    memory_limit_bytes: usize,
) -> Result<SessionContext> {
    let runtime = RuntimeEnvBuilder::new()
        .with_memory_limit(memory_limit_bytes.max(1024), 1.0)
        .build_arc()?;
    let cfg = SessionConfig::new().with_information_schema(false);
    let ctx = SessionContext::new_with_config_rt(cfg, runtime);
    for src in sources {
        match &src.data {
            ViewSourceData::ParquetBytes(bytes) => {
                let builder =
                    ParquetRecordBatchReaderBuilder::try_new(bytes::Bytes::copy_from_slice(bytes))?;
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
                register_view_file_source(&ctx, &src.alias, path, format).await?;
            }
        }
    }
    Ok(ctx)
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
}
