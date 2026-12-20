use crate::branding::{DEFAULT_HOME_DIR_NAME, DEFAULT_HTTP_PORT, DEFAULT_SPACE_ID, ENV_HOME};
use crate::scope::ScopeMode;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RedactMode {
    Block,
    Mask,
    Off,
}

impl Default for RedactMode {
    fn default() -> Self {
        Self::Block
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MountConfig {
    pub backend: String, // s3 | r2 | fs | http
    #[serde(default)]
    pub bucket: String,
    #[serde(default)]
    pub region: String,
    #[serde(default)]
    pub endpoint: String,
    #[serde(default)]
    pub root: String,
    #[serde(default = "default_access_mode")]
    pub access_mode: String, // read_only | read_write
    #[serde(default)]
    pub access_key_id_env: String,
    #[serde(default)]
    pub secret_access_key_env: String,
    #[serde(default)]
    pub virtual_host_style: bool,
    #[serde(default)]
    pub disable_write_with_if_match: bool,
}

impl Default for MountConfig {
    fn default() -> Self {
        Self {
            backend: String::new(),
            bucket: String::new(),
            region: String::new(),
            endpoint: String::new(),
            root: String::new(),
            access_mode: default_access_mode(),
            access_key_id_env: String::new(),
            secret_access_key_env: String::new(),
            virtual_host_style: false,
            disable_write_with_if_match: false,
        }
    }
}

fn default_access_mode() -> String {
    "read_only".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SignalCuesConfig {
    #[serde(default)]
    pub retraction: Vec<String>,
    #[serde(default)]
    pub correction: Vec<String>,
    #[serde(default)]
    pub durable_rule: Vec<String>,
    #[serde(default)]
    pub decision: Vec<String>,
    #[serde(default)]
    pub preference: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TranscriptsConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub exclude_paths: Vec<String>,
    #[serde(default = "default_max_turn_chars")]
    pub max_turn_chars: usize,
    #[serde(default)]
    pub cursor_ssh_probe: bool,
    #[serde(default)]
    pub custom_signal_cues: SignalCuesConfig,
}

fn default_true() -> bool {
    true
}

fn default_max_turn_chars() -> usize {
    32_768
}

impl Default for TranscriptsConfig {
    fn default() -> Self {
        Self {
            enabled: default_true(),
            exclude_paths: Vec::new(),
            max_turn_chars: default_max_turn_chars(),
            cursor_ssh_probe: false,
            custom_signal_cues: SignalCuesConfig::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DreamConfig {
    #[serde(default = "default_nudge_min_sessions")]
    pub nudge_min_sessions: usize,
    #[serde(default = "default_nudge_min_signal_turns")]
    pub nudge_min_signal_turns: usize,
    #[serde(default = "default_lease_ttl_secs")]
    pub lease_ttl_secs: u64,
    #[serde(default = "default_max_packet_chars")]
    pub max_packet_chars: usize,
    #[serde(default)]
    pub headless_runner: String,
}

fn default_nudge_min_sessions() -> usize {
    5
}

fn default_nudge_min_signal_turns() -> usize {
    10
}

fn default_lease_ttl_secs() -> u64 {
    900
}

fn default_max_packet_chars() -> usize {
    36_000
}

impl Default for DreamConfig {
    fn default() -> Self {
        Self {
            nudge_min_sessions: default_nudge_min_sessions(),
            nudge_min_signal_turns: default_nudge_min_signal_turns(),
            lease_ttl_secs: default_lease_ttl_secs(),
            max_packet_chars: default_max_packet_chars(),
            headless_runner: String::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum SyncEncryptionMode {
    #[default]
    None,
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
    10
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
            encryption: SyncEncryptionMode::None,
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
            max_cache_gb: default_max_cache_gb(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SpaceConfig {
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub priority: i32,
    #[serde(default)]
    pub git_remotes: Vec<String>,
    #[serde(default)]
    pub paths: Vec<String>,
    #[serde(default)]
    pub root_dir: String,
    #[serde(default)]
    pub memory_dir: String,
    #[serde(default)]
    pub data_dir: String,
    #[serde(default)]
    pub credentials_file: String,
    #[serde(default)]
    pub redact_mode: Option<RedactMode>,
    #[serde(default)]
    pub scope_mode: Option<ScopeMode>,
    #[serde(default)]
    pub mounts: BTreeMap<String, MountConfig>,
    #[serde(default)]
    pub sync: SyncConfig,
    #[serde(default)]
    pub data_plane: DataPlaneConfig,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum StopNudgeMode {
    /// Default: silence casual discussion, read-only exploration, and desktop micro-taxonomy
    /// bubbles; only nudge on unpersisted file edits, explicit memory retractions, or unlinked
    /// datasets/views. Background transcript ingest, citation flush, and headless auto-dream
    /// always remain active.
    #[default]
    EditsOnly,
    /// Strict mode: enable all Stop Hook nudges including exploration, deep chat, and desktop
    /// micro-taxonomy reminders.
    All,
    /// Fully silent Stop Hook: never emit blocking chat reminders (background transcript ingest,
    /// citation flush, and headless auto-dream still run normally).
    Off,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct HooksConfig {
    #[serde(default)]
    pub stop_nudge: StopNudgeMode,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    #[serde(default = "default_http_port")]
    pub http_port: u16,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_hosts: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub release_repo: String,
    #[serde(default = "default_device_label")]
    pub device_label: String,
    #[serde(default)]
    pub redact_mode: RedactMode,
    #[serde(default = "default_wal_seal_ops")]
    pub wal_seal_ops: usize,
    #[serde(default = "default_wal_seal_idle_secs")]
    pub wal_seal_idle_secs: u64,
    #[serde(default = "default_max_cache_gb")]
    pub max_cache_gb: u64,
    #[serde(default)]
    pub mounts: BTreeMap<String, MountConfig>,
    #[serde(default)]
    pub hooks: HooksConfig,
    #[serde(default)]
    pub transcripts: TranscriptsConfig,
    #[serde(default)]
    pub dream: DreamConfig,
    #[serde(default)]
    pub scope_mode: ScopeMode,
    #[serde(default)]
    pub sync: SyncConfig,
    #[serde(default)]
    pub data_plane: DataPlaneConfig,
    #[serde(default, alias = "namespaces")]
    pub spaces: BTreeMap<String, SpaceConfig>,
}

fn default_http_port() -> u16 {
    DEFAULT_HTTP_PORT
}

fn default_device_label() -> String {
    std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("COMPUTERNAME"))
        .unwrap_or_else(|_| "local-device".to_string())
}

fn default_wal_seal_ops() -> usize {
    200
}

fn default_wal_seal_idle_secs() -> u64 {
    300
}

fn default_max_cache_gb() -> u64 {
    20
}

impl Default for Config {
    fn default() -> Self {
        Self {
            http_port: default_http_port(),
            allowed_hosts: Vec::new(),
            release_repo: String::new(),
            device_label: default_device_label(),
            redact_mode: RedactMode::default(),
            wal_seal_ops: default_wal_seal_ops(),
            wal_seal_idle_secs: default_wal_seal_idle_secs(),
            max_cache_gb: default_max_cache_gb(),
            mounts: BTreeMap::new(),
            hooks: HooksConfig::default(),
            transcripts: TranscriptsConfig::default(),
            dream: DreamConfig::default(),
            scope_mode: ScopeMode::default(),
            sync: SyncConfig::default(),
            data_plane: DataPlaneConfig::default(),
            spaces: BTreeMap::new(),
        }
    }
}

impl Config {
    pub fn load_or_default(home: &Path) -> Self {
        let cfg_path = home.join("config.toml");
        if let Ok(raw) = std::fs::read_to_string(&cfg_path) {
            if let Ok(cfg) = toml::from_str::<Self>(&raw) {
                return cfg;
            }
        }
        Self::default()
    }

    /// Synthesize the effective isolated `Config` for `space_id`.
    /// Named spaces strictly use only their own `mounts`, `sync`, and `data_plane`
    /// and never inherit sensitive storage/sync bindings from `default`.
    pub fn effective_for_space(&self, space_id: &str) -> Self {
        if space_id == DEFAULT_SPACE_ID || space_id.trim().is_empty() {
            return self.clone();
        }
        let sp = self.spaces.get(space_id).cloned().unwrap_or_default();
        Self {
            http_port: self.http_port,
            allowed_hosts: self.allowed_hosts.clone(),
            release_repo: self.release_repo.clone(),
            device_label: self.device_label.clone(),
            redact_mode: sp.redact_mode.unwrap_or_else(|| self.redact_mode.clone()),
            wal_seal_ops: self.wal_seal_ops,
            wal_seal_idle_secs: self.wal_seal_idle_secs,
            max_cache_gb: self.max_cache_gb,
            mounts: sp.mounts,
            hooks: self.hooks.clone(),
            transcripts: self.transcripts.clone(),
            dream: self.dream.clone(),
            scope_mode: sp.scope_mode.unwrap_or(self.scope_mode),
            sync: sp.sync,
            data_plane: sp.data_plane,
            spaces: BTreeMap::new(),
        }
    }

    pub fn save(&self, home: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(home)?;
        let body = toml::to_string_pretty(self).map_err(std::io::Error::other)?;
        let cfg_path = home.join("config.toml");
        let tmp_path = home.join(format!("config.toml.tmp-{}", crate::models::new_ulid()));
        std::fs::write(&tmp_path, body)?;
        std::fs::rename(&tmp_path, &cfg_path)?;
        Ok(())
    }

    pub fn normalized_allowed_hosts(&self) -> std::collections::HashSet<String> {
        let mut out = std::collections::HashSet::new();
        for raw in &self.allowed_hosts {
            if let Some(h) = normalize_allowed_host(raw) {
                out.insert(h);
            }
        }
        out
    }
}

/// Parse an HTTP `Host` or `Origin` authority (`host[:port]` or `[ipv6][:port]`) into a
/// Extract and validate host + optional port from an HTTP `Host` / `Origin` authority into a
/// canonical lowercase bare host (without brackets, port, or trailing DNS dot) and optional port.
/// Rejects malformed ports, userinfo (`@`), paths (`/`, `?`, `#`), and whitespace.
pub fn extract_authority_host_port(authority: &str) -> Option<(String, Option<u16>)> {
    let trimmed = authority.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix('[') {
        let (ipv6, tail) = rest.split_once(']')?;
        let port = if !tail.is_empty() {
            let port_str = tail.strip_prefix(':')?;
            Some(port_str.parse::<u16>().ok()?)
        } else {
            None
        };
        if ipv6.is_empty() || !ipv6.bytes().all(|b| b.is_ascii_hexdigit() || b == b':') {
            return None;
        }
        return Some((ipv6.to_ascii_lowercase(), port));
    }

    let (raw_host, port) = match trimmed.split_once(':') {
        Some((h, port_str)) => (h, Some(port_str.parse::<u16>().ok()?)),
        None => (trimmed, None),
    };

    let clean = raw_host.trim_end_matches('.');
    if clean.is_empty() {
        return None;
    }
    for ch in clean.chars() {
        if ch.is_whitespace() || matches!(ch, '/' | '?' | '#' | '@' | '[' | ']') {
            return None;
        }
    }
    Some((clean.to_ascii_lowercase(), port))
}

/// Extract and validate only the host from an HTTP `Host` / `Origin` authority.
pub fn extract_authority_host(authority: &str) -> Option<String> {
    extract_authority_host_port(authority).map(|(host, _)| host)
}

/// Normalize a user-configured `allowed_hosts` entry from `config.toml` into the same
/// canonical lowercase bare host representation produced by `extract_authority_host`.
/// Accepts bare IPv4/domain (`100.64.0.42`, `node.tail.ts.net.`), bare or bracketed IPv6,
/// and tolerates accidental `http(s)://`, `:port`, or trailing `/...`.
pub fn normalize_allowed_host(raw: &str) -> Option<String> {
    let mut s = raw.trim();
    if let Some(rest) = s.strip_prefix("https://") {
        s = rest;
    } else if let Some(rest) = s.strip_prefix("http://") {
        s = rest;
    }
    if let Some((authority, _)) = s.split_once('/') {
        s = authority;
    }
    if !s.starts_with('[') && s.matches(':').count() >= 2 {
        if s.bytes().all(|b| b.is_ascii_hexdigit() || b == b':') {
            return Some(s.to_ascii_lowercase());
        }
        return None;
    }
    extract_authority_host(s)
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct MountCredentials {
    #[serde(default)]
    pub access_key_id: String,
    #[serde(default)]
    pub secret_access_key: String,
    #[serde(default)]
    pub region: String,
    #[serde(default)]
    pub endpoint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct SpaceCredentials {
    #[serde(default)]
    pub mounts: BTreeMap<String, MountCredentials>,
}

/// Strictly machine-local credentials file stored at `<home>/credentials.toml` (mode `0600`).
/// Never serialized into OpLog or synced to Git.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct CredentialsFile {
    /// Optional distribution repository override (e.g. `owner/custom-releases`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub release_repo: String,
    /// Optional GitHub Fine-grained PAT (`Contents: Read-only`)
    /// used by `chaosfold update` when pulling from a private release mirror.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub release_token: String,
    #[serde(default)]
    pub mounts: BTreeMap<String, MountCredentials>,
    #[serde(default, alias = "namespaces")]
    pub spaces: BTreeMap<String, SpaceCredentials>,
}

impl CredentialsFile {
    pub fn load_from_path(cred_path: &Path) -> Self {
        if let Ok(raw) = std::fs::read_to_string(cred_path) {
            if let Ok(creds) = toml::from_str::<Self>(&raw) {
                return creds;
            }
        }
        Self::default()
    }

    pub fn load_or_default(home: &Path) -> Self {
        Self::load_from_path(&home.join("credentials.toml"))
    }

    /// Load credentials strictly isolated to `space_id`:
    /// - `"default"` reads only top-level `[mounts.*]` from `<global_home>/credentials.toml`.
    /// - Named `<id>` reads `explicit_file` (when configured), otherwise ONLY `[spaces.<id>.mounts.*]`
    ///   from `<global_home>/credentials.toml`, and never inherits top-level `[mounts.*]`.
    pub fn load_for_space(
        global_home: &Path,
        space_id: &str,
        explicit_file: Option<&Path>,
    ) -> Self {
        if space_id == DEFAULT_SPACE_ID || space_id.trim().is_empty() {
            let root = Self::load_or_default(global_home);
            return Self {
                release_repo: String::new(),
                release_token: String::new(),
                mounts: root.mounts,
                spaces: BTreeMap::new(),
            };
        }
        if let Some(custom_path) = explicit_file {
            let custom = Self::load_from_path(custom_path);
            let mounts = if !custom.mounts.is_empty() {
                custom.mounts
            } else {
                custom
                    .spaces
                    .get(space_id)
                    .map(|n| n.mounts.clone())
                    .unwrap_or_default()
            };
            return Self {
                release_repo: String::new(),
                release_token: String::new(),
                mounts,
                spaces: BTreeMap::new(),
            };
        }
        let root = Self::load_or_default(global_home);
        let mounts = root
            .spaces
            .get(space_id)
            .map(|n| n.mounts.clone())
            .unwrap_or_default();
        Self {
            release_repo: String::new(),
            release_token: String::new(),
            mounts,
            spaces: BTreeMap::new(),
        }
    }

    pub fn find_mount(&self, mount_name: &str, bucket: &str) -> Option<&MountCredentials> {
        if let Some(c) = self.mounts.get(mount_name) {
            return Some(c);
        }
        if !bucket.is_empty() {
            if let Some(c) = self.mounts.get(bucket) {
                return Some(c);
            }
        }
        None
    }

    pub fn save_secure(&self, home: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(home)?;
        let body = toml::to_string_pretty(self).map_err(std::io::Error::other)?;
        let cred_path = home.join("credentials.toml");
        let tmp_path = home.join(format!("credentials.toml.tmp-{}", crate::models::new_ulid()));
        std::fs::write(&tmp_path, body)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&tmp_path, std::fs::Permissions::from_mode(0o600));
        }
        std::fs::rename(&tmp_path, &cred_path)?;
        Ok(())
    }
}

/// Resolve the Unix Domain Socket path safely within macOS's 104-byte `sun_path` limit.
/// Uses `<home>/run/daemon.sock` whenever it fits (<= 96 bytes); falls back to a deterministic
/// user-scoped `/tmp/chaosfold-<blake3_16>.sock` for deep test/custom `--home` paths.
pub fn resolve_socket_path(home: &Path) -> PathBuf {
    let preferred = home.join("run").join("daemon.sock");
    if preferred.to_string_lossy().len() <= 96 {
        return preferred;
    }
    let canonical = std::fs::canonicalize(home).unwrap_or_else(|_| home.to_path_buf());
    let hash = blake3::hash(canonical.to_string_lossy().as_bytes()).to_hex()[..16].to_string();
    std::env::temp_dir().join(format!("cf-{}.sock", hash))
}

/// Resolve the home directory: explicit override -> env var -> ~/.chaosfold.
pub fn resolve_home_dir(explicit: Option<&Path>) -> PathBuf {
    if let Some(path) = explicit {
        return path.to_path_buf();
    }
    if let Ok(env_val) = std::env::var(ENV_HOME) {
        if !env_val.trim().is_empty() {
            return PathBuf::from(env_val);
        }
    }
    let home = std::env::var("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("."));
    home.join(DEFAULT_HOME_DIR_NAME)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::Mutex;

    pub(crate) static ENV_LOCK: Mutex<()> = Mutex::new(());

    pub(crate) fn restore_env(key: &str, val: Option<String>) {
        match val {
            Some(v) => std::env::set_var(key, v),
            None => std::env::remove_var(key),
        }
    }

    #[test]
    fn config_defaults_and_loading() {
        let _g = ENV_LOCK.lock().unwrap();

        let prev_host = std::env::var("HOSTNAME").ok();
        let prev_comp = std::env::var("COMPUTERNAME").ok();

        std::env::set_var("HOSTNAME", "host-a");
        std::env::remove_var("COMPUTERNAME");
        assert_eq!(Config::default().device_label, "host-a");

        std::env::remove_var("HOSTNAME");
        std::env::set_var("COMPUTERNAME", "comp-b");
        assert_eq!(Config::default().device_label, "comp-b");

        std::env::remove_var("COMPUTERNAME");
        let def = Config::default();
        assert_eq!(def.device_label, "local-device");
        assert_eq!(def.http_port, DEFAULT_HTTP_PORT);
        assert_eq!(def.redact_mode, RedactMode::Block);
        assert_eq!(def.wal_seal_ops, 200);
        assert_eq!(def.wal_seal_idle_secs, 300);
        assert_eq!(def.max_cache_gb, 20);
        assert!(def.mounts.is_empty());
        assert_eq!(def.hooks.stop_nudge, StopNudgeMode::EditsOnly);

        let base = std::env::temp_dir().join(format!("cf-cfg-test-{}", crate::models::new_ulid()));
        std::fs::create_dir_all(&base).unwrap();

        // Missing config.toml falls back to default
        let missing = Config::load_or_default(&base);
        assert_eq!(missing.http_port, DEFAULT_HTTP_PORT);

        // Invalid TOML falls back to default
        std::fs::write(base.join("config.toml"), "not = [valid toml").unwrap();
        let invalid = Config::load_or_default(&base);
        assert_eq!(invalid.http_port, DEFAULT_HTTP_PORT);

        // Minimal TOML triggers all serde default helpers including MountConfig::access_mode,
        // TranscriptsConfig, and DreamConfig defaults.
        std::fs::write(
            base.join("config.toml"),
            r#"
[mounts.data]
backend = "s3"
bucket = "bkt"

[hooks]

[transcripts]

[dream]

[sync]
[sync.git]
[data_plane]
"#,
        )
        .unwrap();
        let loaded = Config::load_or_default(&base);
        assert_eq!(loaded.http_port, DEFAULT_HTTP_PORT);
        assert_eq!(loaded.mounts["data"].access_mode, "read_only");
        assert_eq!(loaded.mounts["data"].bucket, "bkt");
        assert_eq!(loaded.hooks.stop_nudge, StopNudgeMode::EditsOnly);
        assert!(loaded.transcripts.enabled);
        assert_eq!(loaded.transcripts.max_turn_chars, 32_768);
        assert_eq!(loaded.dream.nudge_min_sessions, 5);
        assert_eq!(loaded.dream.nudge_min_signal_turns, 10);
        assert_eq!(loaded.dream.lease_ttl_secs, 900);
        assert_eq!(loaded.dream.max_packet_chars, 36_000);
        assert!(!loaded.sync.enabled);
        assert_eq!(loaded.sync.backend, "none");
        assert_eq!(loaded.sync.interval_secs, 60);
        assert_eq!(loaded.sync.encryption.as_str(), "none");
        assert_eq!(SyncEncryptionMode::XChaCha20Poly1305.as_str(), "xchacha20poly1305");
        assert_eq!(loaded.sync.key_file, "sync.key");
        assert_eq!(loaded.sync.compact_min_segments, 200);
        assert_eq!(loaded.sync.compact_min_interval_secs, 86_400);
        assert_eq!(loaded.sync.compact_gc_grace_secs, 600);
        assert_eq!(loaded.sync.compact_retention_days, 90);
        assert_eq!(loaded.sync.pull_concurrency, 16);
        assert_eq!(loaded.sync.git.branch, "main");
        assert_eq!(loaded.sync.git.author_name, crate::branding::SYNC_GIT_AUTHOR);
        assert_eq!(loaded.sync.git.author_email, crate::branding::SYNC_GIT_EMAIL);
        assert!(loaded.data_plane.sync_tables);
        assert!(!loaded.data_plane.encrypt_tables);
        assert_eq!(loaded.data_plane.max_cache_bytes(), 20 * 1024 * 1024 * 1024);
        assert_eq!(loaded.sync.git.max_segment_mb, 10);
        assert_eq!(loaded.data_plane.mode, "local");
        assert!(loaded.data_plane.share_sync_opendal);
        assert!(!loaded.data_plane.sync_transcripts);
        assert_eq!(loaded.data_plane.transcript_encryption, TranscriptEncryptionMode::Unset);
        assert_eq!(TranscriptEncryptionMode::Unset.as_str(), "unset");
        assert_eq!(TranscriptEncryptionMode::None.as_str(), "none");
        assert_eq!(TranscriptEncryptionMode::XChaCha20Poly1305.as_str(), "xchacha20poly1305");

        let mut to_save = loaded.clone();
        to_save.sync.enabled = true;
        to_save.sync.backend = "git".into();
        to_save.sync.encryption = SyncEncryptionMode::XChaCha20Poly1305;
        to_save.sync.git.url = "https://github.com/example/memory-sync.git".into();
        to_save.data_plane.transcript_encryption = TranscriptEncryptionMode::XChaCha20Poly1305;
        to_save.hooks.stop_nudge = StopNudgeMode::All;
        to_save.save(&base).unwrap();
        let reloaded = Config::load_or_default(&base);
        assert!(reloaded.sync.enabled);
        assert_eq!(reloaded.sync.backend, "git");
        assert_eq!(reloaded.sync.encryption, SyncEncryptionMode::XChaCha20Poly1305);
        assert_eq!(reloaded.data_plane.transcript_encryption, TranscriptEncryptionMode::XChaCha20Poly1305);
        assert_eq!(reloaded.hooks.stop_nudge, StopNudgeMode::All);
        assert_eq!(reloaded.sync.git.url, "https://github.com/example/memory-sync.git");

        to_save.hooks.stop_nudge = StopNudgeMode::Off;
        to_save.save(&base).unwrap();
        assert_eq!(Config::load_or_default(&base).hooks.stop_nudge, StopNudgeMode::Off);

        let _ = std::fs::remove_dir_all(&base);
        restore_env("HOSTNAME", prev_host);
        restore_env("COMPUTERNAME", prev_comp);
    }

    #[test]
    fn resolves_socket_and_home_paths() {
        let _g = ENV_LOCK.lock().unwrap();

        // Short path fits within 96 bytes
        let short = PathBuf::from("/tmp/cf-s");
        assert_eq!(resolve_socket_path(&short), short.join("run").join("daemon.sock"));

        // Long non-existent path exercises fallback without canonicalize
        let long_missing = PathBuf::from(format!("/tmp/{}", "a".repeat(110)));
        let sock_missing = resolve_socket_path(&long_missing);
        assert!(sock_missing.to_string_lossy().contains("cf-"));
        assert!(sock_missing.to_string_lossy().ends_with(".sock"));

        // Long existing path exercises canonicalize Ok path
        let long_real = std::env::temp_dir().join(format!("chaosfold-{}-{}", "b".repeat(90), crate::models::new_ulid()));
        std::fs::create_dir_all(&long_real).unwrap();
        let sock_real = resolve_socket_path(&long_real);
        assert!(sock_real.to_string_lossy().ends_with(".sock"));
        let _ = std::fs::remove_dir_all(&long_real);

        // resolve_home_dir branches
        let prev_env = std::env::var(ENV_HOME).ok();
        let prev_home = std::env::var("HOME").ok();

        let explicit = PathBuf::from("/custom/home");
        assert_eq!(resolve_home_dir(Some(&explicit)), explicit);

        std::env::set_var(ENV_HOME, "/env/cf-home");
        assert_eq!(resolve_home_dir(None), PathBuf::from("/env/cf-home"));

        // Whitespace-only ENV_HOME falls through to HOME
        std::env::set_var(ENV_HOME, "   ");
        std::env::set_var("HOME", "/Users/tester");
        assert_eq!(
            resolve_home_dir(None),
            PathBuf::from("/Users/tester").join(DEFAULT_HOME_DIR_NAME)
        );

        // Missing HOME falls back to "."
        std::env::remove_var(ENV_HOME);
        std::env::remove_var("HOME");
        assert_eq!(resolve_home_dir(None), PathBuf::from(".").join(DEFAULT_HOME_DIR_NAME));

        restore_env(ENV_HOME, prev_env);
        restore_env("HOME", prev_home);
    }

    #[test]
    fn credentials_file_save_load_and_lookup() {
        let base = std::env::temp_dir().join(format!("cf-creds-test-{}", crate::models::new_ulid()));
        // Missing file -> empty default
        let empty = CredentialsFile::load_or_default(&base);
        assert!(empty.mounts.is_empty());
        assert!(empty.find_mount("demo-s3", "bkt").is_none());

        // Save with 0600 permissions and reload
        let mut creds = CredentialsFile::default();
        creds.mounts.insert(
            "demo-s3".into(),
            MountCredentials {
                access_key_id: "id-1".into(),
                secret_access_key: "key-1".into(),
                region: "us-east-1".into(),
                endpoint: "https://s3.example.com".into(),
            },
        );
        creds.mounts.insert(
            "fallback-bucket".into(),
            MountCredentials {
                access_key_id: "id-2".into(),
                secret_access_key: "key-2".into(),
                region: String::new(),
                endpoint: String::new(),
            },
        );
        creds.save_secure(&base).unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(base.join("credentials.toml"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }

        let loaded = CredentialsFile::load_or_default(&base);
        assert_eq!(loaded, creds);
        assert_eq!(
            loaded.find_mount("demo-s3", "other").unwrap().access_key_id,
            "id-1"
        );
        assert_eq!(
            loaded.find_mount("unknown-mount", "fallback-bucket").unwrap().access_key_id,
            "id-2"
        );
        assert!(loaded.find_mount("unknown-mount", "").is_none());

        // Invalid TOML -> falls back cleanly to empty default
        std::fs::write(base.join("credentials.toml"), "[[[invalid toml").unwrap();
        assert!(CredentialsFile::load_or_default(&base).mounts.is_empty());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn namespace_effective_config_and_strict_credentials_isolation() {
        let base = std::env::temp_dir().join(format!("cf-ns-cfg-{}", crate::models::new_ulid()));
        std::fs::create_dir_all(&base).unwrap();

        let mut cfg = Config::default();
        cfg.sync.enabled = true;
        cfg.sync.backend = "git".into();
        cfg.sync.git.url = "https://git.example.com/team/sync.git".into();
        cfg.mounts.insert(
            "personal_storage".into(),
            MountConfig {
                backend: "s3".into(),
                bucket: "personal-bkt".into(),
                region: "us-east-1".into(),
                access_mode: "read_write".into(),
                ..MountConfig::default()
            },
        );
        cfg.data_plane.mode = "opendal".into();
        cfg.data_plane.mount_name = "personal_storage".into();

        let mut corp = SpaceConfig::default();
        corp.label = "Corp".into();
        corp.redact_mode = Some(RedactMode::Mask);
        corp.scope_mode = Some(ScopeMode::Unified);
        corp.mounts.insert(
            "corp_s3".into(),
            MountConfig {
                backend: "s3".into(),
                bucket: "corp-bkt".into(),
                region: "us-west-2".into(),
                ..MountConfig::default()
            },
        );
        cfg.spaces.insert("corp".into(), corp);

        // Default inherits top-level config
        let def_eff = cfg.effective_for_space(DEFAULT_SPACE_ID);
        assert!(def_eff.sync.enabled);
        assert!(def_eff.mounts.contains_key("personal_storage"));
        assert_eq!(def_eff.data_plane.mode, "opendal");

        // Named space NEVER inherits personal sync, mounts, or data_plane
        let corp_eff = cfg.effective_for_space("corp");
        assert!(!corp_eff.sync.enabled);
        assert_eq!(corp_eff.sync.backend, "none");
        assert!(corp_eff.mounts.contains_key("corp_s3"));
        assert!(!corp_eff.mounts.contains_key("personal_storage"));
        assert_eq!(corp_eff.data_plane.mode, "local");
        assert_eq!(corp_eff.redact_mode, RedactMode::Mask);
        assert_eq!(corp_eff.scope_mode, ScopeMode::Unified);

        // Unknown space yields isolated empty defaults
        let unknown_eff = cfg.effective_for_space("missing");
        assert!(unknown_eff.mounts.is_empty());
        assert!(!unknown_eff.sync.enabled);

        // Centralized credentials.toml partitioned strictly by space
        let mut creds = CredentialsFile::default();
        creds.mounts.insert(
            "personal_storage".into(),
            MountCredentials {
                access_key_id: "personal-id".into(),
                secret_access_key: "personal-key".into(),
                region: "us-east-1".into(),
                endpoint: String::new(),
            },
        );
        let mut corp_ns_creds = SpaceCredentials::default();
        corp_ns_creds.mounts.insert(
            "corp_s3".into(),
            MountCredentials {
                access_key_id: "corp-id".into(),
                secret_access_key: "corp-key".into(),
                region: "us-west-2".into(),
                endpoint: String::new(),
            },
        );
        creds.spaces.insert("corp".into(), corp_ns_creds);
        creds.save_secure(&base).unwrap();

        let def_loaded = CredentialsFile::load_for_space(&base, DEFAULT_SPACE_ID, None);
        assert!(def_loaded.find_mount("personal_storage", "").is_some());
        assert!(def_loaded.find_mount("corp_s3", "").is_none());

        let corp_loaded = CredentialsFile::load_for_space(&base, "corp", None);
        assert_eq!(corp_loaded.find_mount("corp_s3", "").unwrap().access_key_id, "corp-id");
        assert!(corp_loaded.find_mount("personal_storage", "").is_none());

        let empty_loaded = CredentialsFile::load_for_space(&base, "unconfigured", None);
        assert!(empty_loaded.mounts.is_empty());

        // Explicit credentials_file supports top-level [mounts.*], [spaces.<id>.mounts.*], and legacy [namespaces.<id>.mounts.*]
        let custom_flat = base.join("corp-flat.toml");
        std::fs::write(
            &custom_flat,
            "[mounts.corp_s3]\naccess_key_id = \"flat-id\"\nsecret_access_key = \"flat-key\"\n",
        )
        .unwrap();
        let flat_loaded = CredentialsFile::load_for_space(&base, "corp", Some(&custom_flat));
        assert_eq!(flat_loaded.find_mount("corp_s3", "").unwrap().access_key_id, "flat-id");

        let custom_ns = base.join("corp-ns.toml");
        std::fs::write(
            &custom_ns,
            "[namespaces.corp.mounts.corp_s3]\naccess_key_id = \"ns-id\"\nsecret_access_key = \"ns-key\"\n",
        )
        .unwrap();
        let ns_loaded = CredentialsFile::load_for_space(&base, "corp", Some(&custom_ns));
        assert_eq!(ns_loaded.find_mount("corp_s3", "").unwrap().access_key_id, "ns-id");

        // SyncConfig::display_target across git & opendal variants
        let mut sc = SyncConfig::default();
        sc.git.url = "https://git.example.com/me/cp.git".into();
        sc.git.branch = "main".into();
        assert_eq!(
            sc.display_target(),
            ("https://git.example.com/me/cp.git".into(), "main".into())
        );
        sc.backend = "opendal".into();
        assert_eq!(sc.display_target(), ("opendal://".into(), "opendal".into()));
        sc.opendal.provider = "fs".into();
        sc.opendal.root = "/tmp/cp-fs".into();
        assert_eq!(sc.display_target(), ("fs:///tmp/cp-fs".into(), "fs".into()));
        sc.opendal.provider = "s3".into();
        sc.opendal.bucket = "demo-bkt".into();
        sc.opendal.root = String::new();
        assert_eq!(sc.display_target(), ("s3://demo-bkt".into(), "s3".into()));
        sc.opendal.root = "/control-plane/".into();
        sc.opendal.mount_name = "work_store".into();
        assert_eq!(
            sc.display_target(),
            ("s3://demo-bkt/control-plane".into(), "work_store".into())
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn authority_host_extraction_and_allowed_hosts_normalization() {
        assert_eq!(extract_authority_host(""), None);
        assert_eq!(extract_authority_host("   "), None);
        assert_eq!(extract_authority_host("127.0.0.1:23653"), Some("127.0.0.1".into()));
        assert_eq!(extract_authority_host("LocalHost"), Some("localhost".into()));
        assert_eq!(
            extract_authority_host("Dev-Node.Tail01.ts.net.:443"),
            Some("dev-node.tail01.ts.net".into())
        );
        assert_eq!(extract_authority_host("[::1]:23653"), Some("::1".into()));
        assert_eq!(extract_authority_host("[FD7A:115C::1]"), Some("fd7a:115c::1".into()));

        // Malformed IPv6 & ports & disallowed chars
        assert_eq!(extract_authority_host("[::1"), None);
        assert_eq!(extract_authority_host("[]:23653"), None);
        assert_eq!(extract_authority_host("[zz::1]:23653"), None);
        assert_eq!(extract_authority_host("[::1]extra"), None);
        assert_eq!(extract_authority_host("[::1]:99999"), None);
        assert_eq!(extract_authority_host("127.0.0.1:abc"), None);
        assert_eq!(extract_authority_host("fd7a:115c::1"), None);
        assert_eq!(extract_authority_host("..."), None);
        assert_eq!(extract_authority_host("user@localhost"), None);
        assert_eq!(extract_authority_host("localhost/path"), None);
        assert_eq!(extract_authority_host("bad host"), None);

        // normalize_allowed_host accepts schemes, trailing paths, bare IPv6, and rejects garbage
        assert_eq!(
            normalize_allowed_host("  https://Dev-Node.ts.net.:23653/ui "),
            Some("dev-node.ts.net".into())
        );
        assert_eq!(
            normalize_allowed_host("http://100.64.0.42:23653"),
            Some("100.64.0.42".into())
        );
        assert_eq!(
            normalize_allowed_host("2001:DB8::1"),
            Some("2001:db8::1".into())
        );
        assert_eq!(normalize_allowed_host("bad:ipv6:zz"), None);
        assert_eq!(normalize_allowed_host("   "), None);

        let mut cfg = Config::default();
        cfg.allowed_hosts = vec![
            "100.64.0.42".into(),
            "dev-node.tail.ts.net.".into(),
            "   ".into(),
        ];
        let set = cfg.normalized_allowed_hosts();
        assert_eq!(set.len(), 2);
        assert!(set.contains("100.64.0.42"));
        assert!(set.contains("dev-node.tail.ts.net"));
        assert_eq!(
            cfg.effective_for_space("corp").allowed_hosts,
            cfg.allowed_hosts
        );
        cfg.hooks.stop_nudge = StopNudgeMode::Off;
        assert_eq!(
            cfg.effective_for_space("corp").hooks.stop_nudge,
            StopNudgeMode::Off
        );
    }
}
