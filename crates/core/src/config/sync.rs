use super::{combine_mount_roots_display, ConfigPath, MountAccessMode, MountConfig};
use crate::error::CoreError;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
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
    pub root: ConfigPath,
    #[serde(default)]
    pub mount_sentinel: ConfigPath,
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

/// Effective `[sync.opendal]` parameters resolved against `[mounts.<name>]` when referenced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedOpenDalSyncTarget {
    pub provider: String,
    pub mount_name: String,
    pub access_mode: MountAccessMode,
    pub bucket: String,
    pub region: String,
    pub endpoint: String,
    pub mount_root: ConfigPath,
    pub sub_root: ConfigPath,
    pub mount_sentinel: ConfigPath,
    pub ak_env: String,
    pub sk_env: String,
    pub virtual_host_style: bool,
    pub disable_if_match: bool,
}

impl ResolvedOpenDalSyncTarget {
    /// Single semantic authority for resolving the `[mounts.<key>]` credentials lookup key:
    /// prefers the explicit `mount_name`, falling back to `provider` (`s3`/`r2`/`fs`) for inline
    /// `[sync.opendal]` targets.
    pub fn cred_lookup_key(&self) -> &str {
        if !self.mount_name.is_empty() {
            self.mount_name.as_str()
        } else {
            self.provider.as_str()
        }
    }

    /// Enforce `access_mode = "read_write"` when this target references a named `[mounts.<name>]`
    /// entry. Inline `[sync.opendal]` configs without `mount_name` are implicitly writable.
    pub fn ensure_writable(&self, context: &str) -> Result<(), CoreError> {
        if !self.mount_name.is_empty() && self.access_mode != MountAccessMode::ReadWrite {
            return Err(CoreError::Validation(format!(
                "mount '{}' has access_mode = '{}' and cannot be used for {} (set access_mode = \"read_write\" under [mounts.{}])",
                self.mount_name,
                self.access_mode.as_str(),
                context,
                self.mount_name
            )));
        }
        Ok(())
    }

    /// Resolve effective non-secret S3/R2 `(region, endpoint)` using the exact precedence shared
    /// by Control Plane object-store construction and target digest verification:
    /// config -> space credentials -> `AWS_REGION` (for region) -> `"us-east-1"` default region.
    pub fn effective_non_secret_s3_params(
        &self,
        creds: &super::CredentialsFile,
    ) -> (String, String) {
        let lookup_key = self.cred_lookup_key();
        let default_cred = super::MountCredentials::default();
        let cred = creds
            .find_mount(lookup_key, &self.bucket)
            .unwrap_or(&default_cred);
        let env_region = std::env::var("AWS_REGION").unwrap_or_default();
        let region = first_non_empty(
            &first_non_empty(&self.region, &cred.region),
            &first_non_empty(&env_region, "us-east-1"),
        );
        let endpoint = first_non_empty(&self.endpoint, &cred.endpoint);
        (region, endpoint)
    }

    /// Validate that the effective OpenDAL Control Plane sync target uses a supported provider
    /// (`fs` | `s3` | `r2`), writable mount permissions (when referencing `[mounts.<name>]`), and
    /// required provider-specific fields, returning the combined root.
    pub fn validate_control_plane(&self) -> Result<String, CoreError> {
        match self.provider.as_str() {
            "fs" | "s3" | "r2" => {}
            other => {
                return Err(CoreError::Validation(format!(
                    "unsupported sync.opendal provider '{}' (expected s3 | r2 | fs)",
                    other
                )));
            }
        }
        self.ensure_writable("sync.opendal writes")?;
        let eff_root = super::combine_mount_roots(&self.provider, &self.mount_root, &self.sub_root)?;
        match self.provider.as_str() {
            "fs" => {
                if eff_root.is_empty() {
                    return Err(CoreError::Validation(
                        "fs backend requires non-empty root directory".into(),
                    ));
                }
            }
            "s3" | "r2" => {
                if self.bucket.trim().is_empty() {
                    return Err(CoreError::Validation(format!(
                        "{} backend requires non-empty bucket",
                        self.provider
                    )));
                }
            }
            _ => unreachable!("provider validated above"),
        }
        Ok(eff_root)
    }
}

fn first_non_empty(a: &str, b: &str) -> String {
    let at = a.trim();
    if !at.is_empty() {
        at.to_string()
    } else {
        b.trim().to_string()
    }
}

impl OpenDalSyncConfig {
    /// Resolve effective `[sync.opendal]` settings against `[mounts.<name>]` (failing closed if
    /// `mount_name` is set but missing from `mounts`).
    pub fn resolve_with_mounts(
        &self,
        mounts: &BTreeMap<String, MountConfig>,
    ) -> Result<ResolvedOpenDalSyncTarget, CoreError> {
        let mount_ref = self.mount_name.trim();
        let default_mount = MountConfig::default();
        let (mount_cfg, access_mode) = if !mount_ref.is_empty() {
            let cfg = mounts.get(mount_ref).ok_or_else(|| {
                CoreError::Validation(format!(
                    "sync.opendal.mount_name '{}' not found in [mounts]",
                    mount_ref
                ))
            })?;
            let mode = cfg.parsed_access_mode()?;
            (cfg, mode)
        } else {
            (&default_mount, MountAccessMode::ReadWrite)
        };
        Ok(ResolvedOpenDalSyncTarget {
            provider: first_non_empty(&self.provider, &mount_cfg.backend).to_ascii_lowercase(),
            mount_name: mount_ref.to_string(),
            access_mode,
            bucket: first_non_empty(&self.bucket, &mount_cfg.bucket),
            region: first_non_empty(&self.region, &mount_cfg.region),
            endpoint: first_non_empty(&self.endpoint, &mount_cfg.endpoint),
            mount_root: mount_cfg.root.clone(),
            sub_root: self.root.clone(),
            mount_sentinel: self.mount_sentinel.clone(),
            ak_env: first_non_empty(&self.access_key_id_env, &mount_cfg.access_key_id_env),
            sk_env: first_non_empty(&self.secret_access_key_env, &mount_cfg.secret_access_key_env),
            virtual_host_style: self.virtual_host_style || mount_cfg.virtual_host_style,
            disable_if_match: self.disable_write_with_if_match
                || mount_cfg.disable_write_with_if_match,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
    pub key_file: ConfigPath,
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
    /// Resolve `(remote_url, branch)` for display/status, consulting `[mounts.<name>]` when
    /// `backend = "opendal"` references a named mount.
    pub fn display_target_with_mounts(
        &self,
        mounts: &BTreeMap<String, MountConfig>,
    ) -> (String, String) {
        if self.backend.eq_ignore_ascii_case("opendal") {
            let mount_ref = self.opendal.mount_name.trim();
            let mount_cfg = (!mount_ref.is_empty())
                .then(|| mounts.get(mount_ref))
                .flatten();
            let resolved_prov = first_non_empty(
                &self.opendal.provider,
                mount_cfg.map(|m| m.backend.as_str()).unwrap_or(""),
            );
            let prov = if resolved_prov.is_empty() {
                "opendal".to_string()
            } else {
                resolved_prov.to_ascii_lowercase()
            };
            let bucket = first_non_empty(
                &self.opendal.bucket,
                mount_cfg.map(|m| m.bucket.as_str()).unwrap_or(""),
            );
            let default_root = ConfigPath::default();
            let mount_root = mount_cfg.map(|m| &m.root).unwrap_or(&default_root);
            let eff_root = combine_mount_roots_display(&prov, mount_root, &self.opendal.root);
            let url = if prov.eq_ignore_ascii_case("fs") {
                format!("fs://{eff_root}")
            } else if eff_root.is_empty() {
                format!("{prov}://{bucket}")
            } else {
                format!("{prov}://{bucket}/{eff_root}")
            };
            let branch = if !mount_ref.is_empty() {
                mount_ref.to_string()
            } else {
                prov
            };
            (url, branch)
        } else {
            (self.git.url.clone(), self.git.branch.clone())
        }
    }

    pub fn display_target(&self) -> (String, String) {
        self.display_target_with_mounts(&BTreeMap::new())
    }
}

fn default_sync_backend() -> String {
    "none".to_string()
}

fn default_sync_interval_secs() -> u64 {
    60
}

fn default_sync_key_file() -> ConfigPath {
    ConfigPath::new("sync.key")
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
    pub root: ConfigPath,
    #[serde(default)]
    pub mount_sentinel: ConfigPath,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_cache_gb: Option<u64>,
}

fn default_data_plane_mode() -> String {
    "local".to_string()
}

impl Default for DataPlaneConfig {
    fn default() -> Self {
        Self {
            mode: default_data_plane_mode(),
            mount_name: String::new(),
            root: ConfigPath::default(),
            mount_sentinel: ConfigPath::default(),
            share_sync_opendal: default_true(),
            sync_transcripts: false,
            transcript_encryption: TranscriptEncryptionMode::Unset,
            sync_tables: default_true(),
            encrypt_tables: false,
            sync_todo_images: false,
            todo_image_encryption: TranscriptEncryptionMode::Unset,
            max_cache_gb: None,
        }
    }
}
