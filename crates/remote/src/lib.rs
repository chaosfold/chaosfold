//! Capability-gated remote object storage layer (`L0-remote`).
//!
//! Sole workspace owner of `opendal`. Every external crate interacts with object
//! storage strictly through narrow capability handles (`ControlPlaneObjectStore`,
//! `DataPlaneObjectStore`, and `ReadOnlyCloudAsset`) without ever constructing
//! or observing raw `opendal::Operator` values.

pub mod cloud_asset;
pub mod config;
pub mod control_plane;
pub mod data_plane;
pub mod types;

pub use cloud_asset::{
    build_cloud_operator, resolve_cloud_mount, CloudOperatorResult, ReadOnlyCloudAsset,
};
pub use config::{
    detect_volume_mountpoint, non_empty, normalize_key_prefix, resolve_secret_with_creds,
};
pub use control_plane::ControlPlaneObjectStore;
pub use data_plane::{
    resolve_data_plane, resolve_read_only_data_plane, DataPlaneObjectStore,
    DataPlaneResolveOutcome,
};
pub use types::{CasWriteOutcome, RemoteCapabilities, RemoteListEntry, RemoteObjectMeta};
