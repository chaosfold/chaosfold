mod cloud;
mod health;
mod local;
mod objects;
mod preview;
mod probe;

use kernel_core::url_parser::ParsedAssetUrl;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use cloud::hydrated_cache_path;
pub(crate) use kernel_remote::{build_cloud_operator, resolve_cloud_mount, CloudOperatorResult};
pub use kernel_remote::ReadOnlyCloudAsset;
pub use health::inspect_asset_health;
pub use local::{
    guess_mime, read_bounded_local_file, resolve_confined_local_path, validate_relative_subpath,
    walk_dir_bounded, ConfinedCloudKey,
};
pub use objects::list_asset_objects;
pub use preview::{read_asset_content_preview, read_asset_content_preview_with_cache};
pub use probe::{probe_external_asset, probe_external_asset_with_creds, probe_prefix_bounded};

pub const MAX_REMOTE_PREVIEW_BYTES: u64 = 5 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProbeOutcome {
    pub status: String, // "ok" | "credentials_required"
    pub parsed: ParsedAssetUrl,
    pub mount_name: String,
    pub kind: String,
    pub mime_type: String,
    pub byte_size: i64,
    pub object_count: i64,
    pub etag: String,
    pub schema: Value,
    pub hint: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AssetObjectEntry {
    pub path: String,
    pub is_dir: bool,
    pub byte_size: i64,
    pub etag: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AssetHealth {
    /// "ready" | "modified" | "missing" | "other_device" | "cloud_ready" | "credentials_required"
    pub status: String,
    pub detail: String,
    pub source_device: String,
}

#[derive(Debug, Clone)]
pub enum ContentPreviewOutcome {
    Bytes {
        bytes: Vec<u8>,
        mime_type: String,
        cache_control: &'static str,
    },
    Error {
        status_code: u16,
        message: String,
    },
}
