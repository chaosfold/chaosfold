mod assertions;
mod catalog;
mod hydrate;
mod materialize;
mod sources;

use kernel_data::assertions::AssertionSuiteResult;
use kernel_data::AnalyticalFormat;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub(crate) use assertions::run_recipe_assertions_app;
pub use assertions::run_recipe_assertions;
pub(crate) use catalog::{catalog_table_name_for_asset_scoped, collect_catalog_sql_tables_scoped};
pub use catalog::{
    format_extension, infer_asset_format, list_analytical_catalog, list_analytical_catalog_scoped,
    unique_table_name,
};
pub use hydrate::{hydrate_cloud_asset_for_sql, stage_cached_file_or_bytes};
pub(crate) use materialize::{
    materialize_and_verify_app, persist_crystallized_storage, stage_materialized_parquet,
    CrystallizedUploadInput,
};
pub use materialize::materialize_and_verify;
pub(crate) use sources::{
    resolve_complete_sources_for_sql, run_unified_sql_scoped_typed, SqlSourceError,
};
pub use sources::{run_unified_sql, run_unified_sql_scoped};

pub(super) const DEFAULT_SQL_TIMEOUT_MS: u64 = 15_000;
pub(super) const DEFAULT_MAX_CLOUD_FILES: usize = 16;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatalogTableInfo {
    pub table_name: String,
    pub title: String,
    pub format: AnalyticalFormat,
    pub source_kind: String, // local_fs | managed_blob | data_plane_artifact | data_plane_fs | cloud_s3
    pub asset_id: Option<String>,
    pub asset_uri: Option<String>,
    pub source_url: String,
    pub sample_sql: String,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct UnifiedSqlRequest {
    pub sql: String,
    pub limit: Option<usize>,
    pub engine: Option<String>, // auto | datafusion | sqlite
    #[serde(default)]
    pub assets: Vec<String>,
    pub max_cloud_files: Option<usize>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct MaterializeRequest {
    pub sql: String,
    pub slug: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub virtual_path: Option<String>,
    pub recipe_uri: Option<String>,
    #[serde(default)]
    pub derived_from: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub assets: Vec<String>,
    #[serde(default)]
    pub assertions: Value,
    pub max_rows: Option<usize>,
    pub max_cloud_files: Option<usize>,
    pub expected_revision: Option<String>,
    #[serde(default)]
    pub resolve_conflicts: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MaterializeReport {
    pub ok: bool,
    pub asset_id: String,
    pub asset_uri: String,
    pub version: String,
    pub revision: String,
    pub publication_id: String,
    pub storage_location: String,
    pub row_count: usize,
    pub byte_size: i64,
    pub blake3_hash: String,
    pub columns: Vec<String>,
    pub verification_status: String,
    pub assertions: AssertionSuiteResult,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct RunAssertionsRequest {
    pub target_table: Option<String>,
    pub sql: Option<String>,
    pub asset_id: Option<String>,
    pub recipe_uri: Option<String>,
    #[serde(default)]
    pub assets: Vec<String>,
    #[serde(default)]
    pub assertions: Value,
    pub max_cloud_files: Option<usize>,
    #[serde(default)]
    pub expected_revision: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunAssertionsReport {
    pub ok: bool,
    pub target_table: String,
    pub verification_status: String,
    pub assertions: AssertionSuiteResult,
}
