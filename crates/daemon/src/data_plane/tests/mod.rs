mod artifacts_sweep;
mod concurrency;
mod edge_and_todo_images;
mod monotonic_and_purge;
mod purge_isolation_and_tables;
mod purge_race_state_machine;
mod rollback_and_rekey;
mod scale_and_rekey_scope;
mod status_and_roundtrip;

pub(super) use kernel_remote::normalize_key_prefix;
pub(super) use super::patch::{
    build_fresh_artifact_patch_op, PendingArtifactPatch, PendingArtifactVersionPatch,
};
pub(super) use super::sync_todo_images::todo_image_remote_key;
pub(super) use super::*;
pub(super) use kernel_core::config::{
    Config, CredentialsFile, DataPlaneConfig, MountConfig, MountCredentials,
    TranscriptEncryptionMode,
};
pub(super) use kernel_core::models::{now_utc_rfc3339, AssetDescriptor};
pub(super) use kernel_core::ops::{ActorRef, OpPayload};
pub(super) use kernel_core::scope::ScopeFilter;
pub(super) use kernel_store::{OpLogManager, Store};
pub(super) use kernel_sync::crypto::{
    decrypt_segment, encrypt_segment, generate_key_bytes, resolve_key_path, write_key_file,
};
pub(super) use serde_json::json;
pub(super) use std::fs;
pub(super) use std::sync::Arc;
pub(super) use tempfile::tempdir;
pub(super) use tokio::sync::Mutex as AsyncMutex;

pub(super) fn mk_mount(backend: &str, bucket: &str, region: &str, endpoint: &str) -> MountConfig {
    MountConfig {
        backend: backend.into(),
        bucket: bucket.into(),
        region: region.into(),
        endpoint: endpoint.into(),
        access_mode: "read_write".into(),
        ..MountConfig::default()
    }
}

pub(super) fn write_config(home: &std::path::Path, cfg: &Config) {
    cfg.save(home).unwrap();
}
