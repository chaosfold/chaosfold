use super::DataPlaneStatusReport;
use anyhow::Result;
use kernel_core::config::{Config, CredentialsFile, TranscriptEncryptionMode};
pub(super) use kernel_remote::{
    DataPlaneObjectStore as ResolvedDataPlane, DataPlaneResolveOutcome as ResolveOutcome,
};
use kernel_store::Store;
use kernel_sync::crypto::load_key;

/// Single authorized daemon entry point resolving a writable Data Plane handle (`ARCH-E015`).
/// Callers outside `data_plane::*` must use `resolve_read_data_plane` or
/// `resolve_table_upload_data_plane` so write/delete capabilities stay policy-gated.
pub(super) fn resolve_data_plane(cfg: &Config, creds: &CredentialsFile) -> ResolveOutcome {
    kernel_remote::resolve_data_plane(cfg, creds)
}

/// Capability-restricted read-only Data Plane handle exposed outside `data_plane::*`.
/// Holds `DataPlaneObjectStore` privately and exposes only read/stat operations so read callers
/// cannot accidentally perform remote writes at compile time.
pub(crate) struct ReadDataPlane {
    inner: ResolvedDataPlane,
}

impl ReadDataPlane {
    pub(crate) fn bucket(&self) -> &str {
        &self.inner.bucket
    }

    pub(super) fn key_prefix(&self) -> &str {
        &self.inner.key_prefix
    }

    pub(super) fn accepted_destination_ids(&self) -> Vec<String> {
        self.inner.accepted_destination_ids()
    }

    pub(super) fn upload_marker(&self, category: &str, key: &str) -> String {
        self.inner.upload_marker(category, key)
    }

    pub(crate) async fn stat_etag(&self, key: &str, fallback: &str) -> Result<String> {
        self.inner.stat_etag(key, fallback).await
    }

    pub(crate) async fn read(&self, key: &str) -> Result<Vec<u8>> {
        self.inner.read(key).await
    }

    pub(super) async fn read_optional(&self, key: &str) -> Result<Option<Vec<u8>>> {
        self.inner.read_optional(key).await
    }
}

/// Capability-restricted table/dataset upload handle exposed outside `data_plane::*`.
/// Constructible ONLY through `resolve_table_upload_data_plane`, which enforces
/// `data_plane.sync_tables == true`.
pub(crate) struct TableUploadDataPlane {
    inner: ResolvedDataPlane,
}

impl TableUploadDataPlane {
    pub(crate) fn key_prefix(&self) -> &str {
        &self.inner.key_prefix
    }

    pub(crate) fn mount_name(&self) -> &str {
        &self.inner.mount_name
    }

    pub(crate) fn upload_marker(&self, category: &str, key: &str) -> String {
        self.inner.upload_marker(category, key)
    }

    pub(crate) fn format_source_url(&self, remote_key: &str) -> String {
        self.inner.format_source_url(remote_key)
    }

    pub(crate) async fn exists(&self, key: &str) -> bool {
        self.inner.exists(key).await
    }

    pub(crate) async fn write(&self, key: &str, bytes: Vec<u8>) -> Result<()> {
        self.inner.write(key, bytes).await
    }
}

/// Resolve a compile-time read-only Data Plane handle from a caller-provided immutable
/// `(cfg, creds)` snapshot (`ARCH-E015`, `SEAM_02`). Permits `read_only` named mounts so
/// historical hydration works without granting write access.
pub(crate) fn resolve_read_data_plane_with_cfg(
    cfg: &Config,
    creds: &CredentialsFile,
) -> Option<ReadDataPlane> {
    match kernel_remote::resolve_read_only_data_plane(cfg, creds) {
        ResolveOutcome::Ready(inner) => Some(ReadDataPlane { inner }),
        _ => None,
    }
}

/// Resolve a compile-time read-only Data Plane handle (hydration, health check, view gate).
/// Permits `read_only` named mounts so historical hydration works without granting write access.
pub(crate) fn resolve_read_data_plane(store: &Store) -> Option<ReadDataPlane> {
    let (cfg, creds) = store.live_config_and_credentials();
    resolve_read_data_plane_with_cfg(&cfg, &creds)
}

/// Resolve a Data Plane handle authorized for table/dataset uploads (`data_plane.sync_tables == true`)
/// from a caller-provided immutable `(cfg, creds)` snapshot so destination, policy, and encryption stay consistent.
pub(crate) fn resolve_table_upload_data_plane(
    cfg: &Config,
    creds: &CredentialsFile,
) -> Option<TableUploadDataPlane> {
    if !cfg.data_plane.sync_tables {
        return None;
    }
    match resolve_data_plane(cfg, creds) {
        ResolveOutcome::Ready(inner) => Some(TableUploadDataPlane { inner }),
        _ => None,
    }
}

#[cfg(test)]
pub(super) fn resolve_ready_data_plane(store: &Store) -> Option<ResolvedDataPlane> {
    let (cfg, creds) = store.live_config_and_credentials();
    match resolve_data_plane(&cfg, &creds) {
        ResolveOutcome::Ready(dp) => Some(dp),
        _ => None,
    }
}

pub(super) fn format_data_plane_source_url(dp: &ResolvedDataPlane, remote_key: &str) -> String {
    dp.format_source_url(remote_key)
}

fn describe_data_plane_outcome(
    outcome: ResolveOutcome,
) -> (bool, bool, String, String, String, String, String) {
    match outcome {
        ResolveOutcome::LocalOnly => (
            false,
            false,
            "local".into(),
            String::new(),
            String::new(),
            String::new(),
            "Local-only data plane (configure [data_plane] mode = \"opendal\" to enable remote object-storage sync)".into(),
        ),
        ResolveOutcome::Unavailable {
            provider,
            mount_name,
            bucket,
            root,
            detail,
        } => (true, false, provider, mount_name, bucket, root, detail),
        ResolveOutcome::Ready(dp) => (
            true,
            true,
            dp.provider,
            dp.mount_name,
            dp.bucket,
            dp.root,
            "Personal Data Plane ready".into(),
        ),
    }
}

pub fn data_plane_status(store: &Store) -> Result<DataPlaneStatusReport> {
    let (cfg, creds) = store.live_config_and_credentials();
    let chunks = store.list_transcript_chunks_for_sync()?;
    let local_transcript_chunks = chunks.iter().filter(|c| c.indexed_local).count();
    let remote_unhydrated_chunks = chunks.iter().filter(|c| !c.indexed_local).count();
    let outcome = resolve_data_plane(&cfg, &creds);
    let (uploaded_objects, uploaded_bytes) = match &outcome {
        ResolveOutcome::Ready(dp) => {
            store.count_data_plane_uploads_for_destinations(&dp.accepted_destination_ids())?
        }
        _ => store.count_data_plane_uploads()?,
    };
    let encryption_key_ready = load_key(store.home(), &cfg.sync).is_ok();
    let transcript_encryption = cfg.data_plane.transcript_encryption.as_str().to_string();
    let transcript_decision_required = cfg.data_plane.sync_transcripts
        && cfg.data_plane.transcript_encryption == TranscriptEncryptionMode::Unset;
    let todo_image_encryption = cfg.data_plane.todo_image_encryption.as_str().to_string();
    let todo_image_decision_required = super::crypto::todo_image_decision_required(&cfg);
    let (configured, ready, provider, mount_name, bucket, root, detail) =
        describe_data_plane_outcome(outcome);

    Ok(DataPlaneStatusReport {
        mode: cfg.data_plane.mode.clone(),
        configured,
        ready,
        provider,
        mount_name,
        bucket,
        root,
        sync_transcripts: cfg.data_plane.sync_transcripts,
        transcript_encryption,
        transcript_decision_required,
        sync_tables: cfg.data_plane.sync_tables,
        encrypt_tables: cfg.data_plane.encrypt_tables,
        sync_todo_images: cfg.data_plane.sync_todo_images,
        todo_image_encryption,
        todo_image_decision_required,
        encryption_key_ready,
        max_cache_bytes: cfg.effective_max_cache_bytes(),
        local_transcript_chunks,
        remote_unhydrated_chunks,
        uploaded_objects,
        uploaded_bytes,
        detail,
    })
}
