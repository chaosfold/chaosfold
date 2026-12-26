//! Dependency-inversion runtime ports decoupling `kernel-app` dataset use cases from
//! HTTP transport (`axum`), remote storage (`opendal`), encryption (`kernel-sync`),
//! and daemon-hosted view/analytical runtime adapters (`Wave 2D`).

use super::error::DatasetError;
use super::uri::ParsedDataUri;
use kernel_core::config::Config;
use kernel_core::models::AssetRecord;
use kernel_data::AnalyticalTableSource;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;

pub type AppFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub struct StructuredUploadPlan<'a> {
    pub parsed: &'a ParsedDataUri,
    pub existing: Option<&'a AssetRecord>,
    pub changed: bool,
    pub version: &'a str,
    pub blake3_hash: &'a str,
    pub ext: &'a str,
    pub kind: &'a str,
    pub want_encrypt: bool,
    pub plain_bytes: &'a [u8],
}

pub struct UploadedLocation {
    pub source_url: String,
    pub mount_name: String,
    pub remote_prefix: String,
    pub encrypted: bool,
}

pub struct CrystallizedUploadOutcome {
    pub source_url: String,
    pub mount_name: String,
    pub remote_prefix: String,
    pub storage_location: String,
    pub want_encrypt: bool,
}

pub struct ViewGateCandidate<'a> {
    pub base_uri: &'a str,
    pub existing_asset: Option<&'a AssetRecord>,
    pub plain_bytes: &'a [u8],
    pub next_version: &'a str,
    pub blake3: &'a str,
    pub schema_json: &'a Value,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalViewRunStatusUpdate {
    pub view_id: String,
    pub expected_revision: String,
    pub generated_at: String,
    pub status_token: String,
}

#[derive(Default)]
pub struct ViewGateOutcome {
    pub linked_views: Vec<Value>,
    pub per_dataset_linked_views: BTreeMap<String, Vec<Value>>,
    pub local_status_updates: Vec<LocalViewRunStatusUpdate>,
    pub read_set_rev_checks: Vec<kernel_store::RevisionCheck>,
}

/// Collaborator port implemented by `kernel-daemon` (or headless test doubles) for I/O
/// operations outside `kernel-store` and `kernel-data`.
pub trait DatasetRuntimePort: Sync {
    fn live_config(&self) -> Config;

    fn read_publication_bytes<'a>(
        &'a self,
        asset: &'a AssetRecord,
        selector: Option<&'a str>,
    ) -> AppFuture<'a, Result<Vec<u8>, DatasetError>>;

    fn can_upload_data_plane(&self) -> bool;

    fn upload_structured_publication<'a>(
        &'a self,
        plan: StructuredUploadPlan<'a>,
    ) -> AppFuture<'a, Result<UploadedLocation, DatasetError>>;

    fn upload_promoted_publication<'a>(
        &'a self,
        asset: &'a AssetRecord,
        target_kind: &'a str,
        next_ver: &'a str,
        plain_bytes: &'a [u8],
        branch_encrypted: bool,
    ) -> AppFuture<'a, Result<UploadedLocation, DatasetError>>;

    fn upload_crystallized_publication<'a>(
        &'a self,
        uri: &'a str,
        slug: &'a str,
        version: &'a str,
        blake3_hash: &'a str,
        parquet_bytes: &'a [u8],
        local_blob_sha256: &'a str,
    ) -> AppFuture<'a, Result<CrystallizedUploadOutcome, DatasetError>>;

    fn stage_temp_parquet(&self, filename: &str, bytes: &[u8]) -> Result<PathBuf, DatasetError>;

    fn resolve_complete_sql_sources<'a>(
        &'a self,
        sql: &'a str,
        explicit_assets: &'a [String],
        max_cloud_files: Option<usize>,
    ) -> AppFuture<'a, Result<Vec<AnalyticalTableSource>, DatasetError>>;

    fn run_view_pre_commit_gate<'a>(
        &'a self,
        candidates: &'a [ViewGateCandidate<'a>],
    ) -> AppFuture<'a, Result<ViewGateOutcome, DatasetError>>;

    fn collect_catalog_sql_tables(&self) -> HashSet<String>;

    fn catalog_table_name_for_asset(&self, asset_id: &str) -> Option<String>;

    fn has_active_views_referencing_dataset(&self, uri: &str) -> bool;

    fn format_put_view_hint(
        &self,
        base_uri: &str,
        kind: &str,
        role: Option<&str>,
        versions_len: usize,
        row_count: usize,
        col_count: usize,
        linked_views: &[Value],
    ) -> Option<String>;
}
