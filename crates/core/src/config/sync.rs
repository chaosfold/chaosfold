use serde::{Deserialize, Serialize};

pub(crate) fn default_true() -> bool {
    true
}

pub(crate) fn default_max_cache_gb() -> u64 {
    20
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum SyncEncryptionMode {
    /// Disallowed legacy plaintext value; rejected fail-closed by `SyncCipher::from_config`
    /// so hand-editing `encryption = "none"` never transmits plaintext Control Plane data
    /// and never silently resets unrelated settings via `Config::load_or_default`.
    None,
    #[default]
    #[serde(rename = "xchacha20poly1305", alias = "xchacha20-poly1305")]
    XChaCha20Poly1305,
}

impl SyncEncryptionMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::None => "none",
            Self::XChaCha20Poly1305 => "xchacha20poly1305",
        }
    }
}

/// Explicit-consent encryption mode for Layer 0 cold transcripts on the Data Plane.
/// Defaults to `Unset` so Chaosfold never silently generates a hidden key or uploads raw
/// conversations before the user explicitly chooses encryption (passphrase/keyfile) or plaintext.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum TranscriptEncryptionMode {
    #[default]
    Unset,
    None,
    #[serde(rename = "xchacha20poly1305", alias = "xchacha20-poly1305")]
    XChaCha20Poly1305,
}

impl TranscriptEncryptionMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Unset => "unset",
            Self::None => "none",
            Self::XChaCha20Poly1305 => "xchacha20poly1305",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitSyncConfig {
    #[serde(default)]
    pub url: String,
    #[serde(default = "default_git_branch")]
    pub branch: String,
    #[serde(default = "default_git_author_name")]
    pub author_name: String,
    #[serde(default = "default_git_author_email")]
    pub author_email: String,
    #[serde(default = "default_max_segment_mb")]
    pub max_segment_mb: u64,
}

fn default_git_branch() -> String {
    "main".to_string()
}

fn default_git_author_name() -> String {
    crate::branding::SYNC_GIT_AUTHOR.to_string()
}

fn default_git_author_email() -> String {
    crate::branding::SYNC_GIT_EMAIL.to_string()
}

fn default_max_segment_mb() -> u64 {
    crate::limits::DEFAULT_MAX_REMOTE_SEGMENT_MB
}

impl Default for GitSyncConfig {
    fn default() -> Self {
        Self {
            url: String::new(),
            branch: default_git_branch(),
            author_name: default_git_author_name(),
            author_email: default_git_author_email(),
            max_segment_mb: default_max_segment_mb(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct OpenDalSyncConfig {
    #[serde(default)]
    pub mount_name: String,
    #[serde(default)]
    pub provider: String, // s3 | r2 | fs
    #[serde(default)]
    pub bucket: String,
    #[serde(default)]
    pub region: String,
    #[serde(default)]
    pub endpoint: String,
    #[serde(default)]
    pub root: String,
    #[serde(default)]
    pub mount_sentinel: String,
    #[serde(default)]
    pub access_key_id_env: String,
    #[serde(default)]
    pub secret_access_key_env: String,
    #[serde(default)]
    pub virtual_host_style: bool,
    #[serde(default)]
    pub disable_write_with_if_match: bool,
    #[serde(default)]
    pub single_writer: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_sync_backend")]
    pub backend: String, // none | git | opendal
    #[serde(default = "default_sync_interval_secs")]
    pub interval_secs: u64,
    #[serde(default)]
    pub encryption: SyncEncryptionMode,
    #[serde(default = "default_sync_key_file")]
    pub key_file: String,
    #[serde(default = "default_compact_min_segments")]
    pub compact_min_segments: usize,
    #[serde(default = "default_compact_min_interval_secs")]
    pub compact_min_interval_secs: u64,
    #[serde(default = "default_compact_gc_grace_secs")]
    pub compact_gc_grace_secs: u64,
    #[serde(default = "default_compact_retention_days")]
    pub compact_retention_days: u32,
    #[serde(default = "default_pull_concurrency")]
    pub pull_concurrency: usize,
    #[serde(default)]
    pub git: GitSyncConfig,
    #[serde(default)]
    pub opendal: OpenDalSyncConfig,
}

impl SyncConfig {
    pub fn display_target(&self) -> (String, String) {
        if self.backend.eq_ignore_ascii_case("opendal") {
            let prov = if self.opendal.provider.trim().is_empty() {
                "opendal"
            } else {
                self.opendal.provider.trim()
            };
            let root = self.opendal.root.trim().trim_matches('/');
            let url = if prov.eq_ignore_ascii_case("fs") {
                format!("fs://{}", self.opendal.root.trim())
            } else if root.is_empty() {
                format!("{}://{}", prov, self.opendal.bucket.trim())
            } else {
                format!("{}://{}/{}", prov, self.opendal.bucket.trim(), root)
            };
            let branch = if !self.opendal.mount_name.trim().is_empty() {
                self.opendal.mount_name.trim().to_string()
            } else {
                prov.to_string()
            };
            (url, branch)
        } else {
            (self.git.url.clone(), self.git.branch.clone())
        }
    }
}

fn default_sync_backend() -> String {
    "none".to_string()
}

fn default_sync_interval_secs() -> u64 {
    60
}

fn default_sync_key_file() -> String {
    "sync.key".to_string()
}

fn default_compact_min_segments() -> usize {
    200
}

fn default_compact_min_interval_secs() -> u64 {
    86_400
}

fn default_compact_gc_grace_secs() -> u64 {
    600
}

fn default_compact_retention_days() -> u32 {
    90
}

fn default_pull_concurrency() -> usize {
    16
}

impl Default for SyncConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            backend: default_sync_backend(),
            interval_secs: default_sync_interval_secs(),
            encryption: SyncEncryptionMode::XChaCha20Poly1305,
            key_file: default_sync_key_file(),
            compact_min_segments: default_compact_min_segments(),
            compact_min_interval_secs: default_compact_min_interval_secs(),
            compact_gc_grace_secs: default_compact_gc_grace_secs(),
            compact_retention_days: default_compact_retention_days(),
            pull_concurrency: default_pull_concurrency(),
            git: GitSyncConfig::default(),
            opendal: OpenDalSyncConfig::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DataPlaneConfig {
    #[serde(default = "default_data_plane_mode")]
    pub mode: String, // local | opendal
    #[serde(default)]
    pub mount_name: String,
    #[serde(default)]
    pub root: String,
    #[serde(default)]
    pub mount_sentinel: String,
    #[serde(default = "default_true")]
    pub share_sync_opendal: bool,
    #[serde(default)]
    pub sync_transcripts: bool,
    #[serde(default)]
    pub transcript_encryption: TranscriptEncryptionMode,
    #[serde(default = "default_true")]
    pub sync_tables: bool,
    #[serde(default)]
    pub encrypt_tables: bool,
    #[serde(default)]
    pub sync_todo_images: bool,
    #[serde(default)]
    pub todo_image_encryption: TranscriptEncryptionMode,
    #[serde(default = "default_max_cache_gb")]
    pub max_cache_gb: u64,
}

fn default_data_plane_mode() -> String {
    "local".to_string()
}

impl DataPlaneConfig {
    pub fn max_cache_bytes(&self) -> u64 {
        self.max_cache_gb.max(1).saturating_mul(1024 * 1024 * 1024)
    }
}

impl Default for DataPlaneConfig {
    fn default() -> Self {
        Self {
            mode: default_data_plane_mode(),
            mount_name: String::new(),
            root: String::new(),
            mount_sentinel: String::new(),
            share_sync_opendal: default_true(),
            sync_transcripts: false,
            transcript_encryption: TranscriptEncryptionMode::Unset,
            sync_tables: default_true(),
            encrypt_tables: false,
            sync_todo_images: false,
            todo_image_encryption: TranscriptEncryptionMode::Unset,
            max_cache_gb: default_max_cache_gb(),
        }
    }
}
