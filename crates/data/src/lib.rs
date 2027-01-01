pub mod assertions;
mod diff;
mod ingest;
mod query;
mod sql_guard;
pub mod view_engine;

#[cfg(test)]
mod tests;

pub use diff::{diff_parquet_bytes, diff_parquet_bytes_with_limit};
pub use ingest::{
    decode_parquet_rows, decode_scalar_parquet_rows, ensure_scalar_parquet_schema,
    extract_parquet_decimal_types, ingest_jsonl_bytes_preserving_decimals,
    ingest_tabular_bytes_to_parquet, merge_preserved_decimal_types, parquet_satisfies_pk,
};
pub use query::{
    execute_analytical_sql, execute_analytical_sql_with_memory_limit, inspect_parquet_bytes,
    materialize_sql_to_parquet, preview_parquet_bytes, DEFAULT_QUERY_MEMORY_LIMIT_BYTES,
};
pub(crate) use sql_guard::arrow_cell_to_json;
pub use sql_guard::{
    canonical_cell_token, canonicalize_decimal_str, detect_analytical_format,
    extract_external_sql_tables, extract_reachable_external_sql_tables,
    extract_referenced_sql_tables, readonly_sql_options, sanitize_sql_table_name,
    validate_readonly_sql, validate_strict_select_sql, AnalyticalFormat, AnalyticalQueryResult,
    AnalyticalTableSource, MaterializedParquetOutput, PreservedDecimalType,
};
