use crate::branding::{DEFAULT_HTTP_PORT, DEFAULT_SPACE_ID};
use crate::scope::ScopeMode;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

mod credentials;
mod glob;
mod path;
mod sync;

pub use credentials::{
    extract_authority_host, extract_authority_host_port, normalize_allowed_host, resolve_home_dir,
    resolve_socket_path, CredentialsFile, MountCredentials, SpaceCredentials,
};
pub use glob::matches_exclude_path;
pub use path::{
    combine_mount_roots, combine_mount_roots_display, combine_mount_roots_with_home,
    expand_tilde_str_with_home, try_expand_tilde_str_with_home, ConfigPath,
};
pub use sync::{
    DataPlaneConfig, GitSyncConfig, OpenDalSyncConfig, ResolvedOpenDalSyncTarget, SyncConfig,
    SyncEncryptionMode, TranscriptEncryptionMode,
};

use sync::{default_max_cache_gb, default_true};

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
    pub root: ConfigPath,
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
            root: ConfigPath::default(),
            access_mode: default_access_mode(),
            access_key_id_env: String::new(),
            secret_access_key_env: String::new(),
            virtual_host_style: false,
            disable_write_with_if_match: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MountAccessMode {
    ReadOnly,
    ReadWrite,
}

impl MountAccessMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read_only",
            Self::ReadWrite => "read_write",
        }
    }
}

impl MountConfig {
    /// Parse and strictly validate `access_mode` (`"read_only"` | `"read_write"`).
    /// Fails closed on empty or unknown values so typos never silently grant write access.
    pub fn parsed_access_mode(&self) -> Result<MountAccessMode, crate::error::CoreError> {
        match self.access_mode.trim().to_ascii_lowercase().as_str() {
            "read_only" => Ok(MountAccessMode::ReadOnly),
            "read_write" => Ok(MountAccessMode::ReadWrite),
            other => Err(crate::error::CoreError::Validation(format!(
                "unsupported mount access_mode '{}' (expected 'read_only' or 'read_write')",
                other
            ))),
        }
    }

    /// Enforce that a named mount explicitly grants `access_mode = "read_write"` before use on
    /// write, upload, or bidirectional sync paths.
    pub fn ensure_writable(
        &self,
        mount_name: &str,
        context: &str,
    ) -> Result<(), crate::error::CoreError> {
        match self.parsed_access_mode()? {
            MountAccessMode::ReadWrite => Ok(()),
            MountAccessMode::ReadOnly => Err(crate::error::CoreError::Validation(format!(
                "mount '{}' has access_mode = 'read_only' and cannot be used for {} (set access_mode = \"read_write\" under [mounts.{}])",
                mount_name, context, mount_name
            ))),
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
    pub root_dir: ConfigPath,
    #[serde(default)]
    pub memory_dir: ConfigPath,
    #[serde(default)]
    pub data_dir: ConfigPath,
    #[serde(default)]
    pub credentials_file: ConfigPath,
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
    #[serde(default)]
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
    /// Load `<home>/config.toml` strictly: returns `Ok(Self::default())` ONLY when the file does
    /// not exist, and returns an explicit error on read or TOML parse failures so broken configs
    /// never silently re-enable privacy-sensitive defaults or wipe routing rules.
    pub fn load_strict(home: &Path) -> Result<Self, crate::error::CoreError> {
        let cfg_path = home.join("config.toml");
        let raw = match std::fs::read_to_string(&cfg_path) {
            Ok(raw) => raw,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(err) => {
                return Err(crate::error::CoreError::Validation(format!(
                    "failed to read {}: {}",
                    cfg_path.display(),
                    err
                )));
            }
        };
        toml::from_str::<Self>(&raw).map_err(|err| {
            crate::error::CoreError::Validation(format!(
                "invalid TOML in {}: {}",
                cfg_path.display(),
                err
            ))
        })
    }

    pub fn load_or_default(home: &Path) -> Self {
        Self::load_strict(home).unwrap_or_default()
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

    /// Save `config.toml` atomically. Read-modify-write mutators MUST prefer `Config::update_locked`
    /// (or hold `lock_config_mutation`) so concurrent CLI/import writers never clobber updates.
    pub fn save(&self, home: &Path) -> std::io::Result<()> {
        let body = toml::to_string_pretty(self).map_err(std::io::Error::other)?;
        crate::atomic_fs::atomic_write_bytes(&home.join("config.toml"), body.as_bytes())
    }

    /// Acquire the shared cross-process `<home>/run/config.lock`, strictly load `config.toml`,
    /// apply `mutator`, and atomically persist the result ONLY when `mutator` returns `Ok(Some(_))`.
    /// When `mutator` returns `Ok(None)`, `config.toml` is left untouched on disk (preserving
    /// concurrent edits and user TOML comments).
    pub fn try_update_locked<T, E, F>(home: &Path, mutator: F) -> Result<Option<T>, E>
    where
        E: From<crate::error::CoreError> + From<std::io::Error>,
        F: FnOnce(&mut Self) -> Result<Option<T>, E>,
    {
        let _guard = lock_config_mutation(home)?;
        let mut cfg = Self::load_strict(home)?;
        let Some(out) = mutator(&mut cfg)? else {
            return Ok(None);
        };
        cfg.save(home)?;
        Ok(Some(out))
    }

    /// Acquire the shared cross-process `<home>/run/config.lock`, strictly load `config.toml`,
    /// apply `mutator`, and atomically persist the result before releasing the lock.
    pub fn update_locked<T, E, F>(home: &Path, mutator: F) -> Result<T, E>
    where
        E: From<crate::error::CoreError> + From<std::io::Error>,
        F: FnOnce(&mut Self) -> Result<T, E>,
    {
        Ok(Self::try_update_locked(home, |cfg| mutator(cfg).map(Some))?
            .expect("unconditional update_locked always yields Some"))
    }

    /// Authoritative L3 local hydration cache limit in bytes: `[data_plane] max_cache_gb` (or a
    /// named space's `[spaces.<id>.data_plane] max_cache_gb`) takes precedence when explicitly
    /// configured, otherwise falls back to top-level `max_cache_gb` (clamped to `>= 1 GiB`).
    pub fn effective_max_cache_bytes(&self) -> u64 {
        self.data_plane
            .max_cache_gb
            .unwrap_or(self.max_cache_gb)
            .max(1)
            .saturating_mul(1024 * 1024 * 1024)
    }

    /// Resolve the human-facing `(remote_url, branch)` for `self.sync`, resolving any
    /// `[mounts.<name>]` references in `self.mounts`.
    pub fn sync_display_target(&self) -> (String, String) {
        self.sync.display_target_with_mounts(&self.mounts)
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

/// Exclusive cross-process OS file lock guard for `<home>/run/config.lock`.
/// Dropping the guard releases the lock.
pub struct ConfigLockGuard(std::fs::File);

impl ConfigLockGuard {
    pub fn file(&self) -> &std::fs::File {
        &self.0
    }
}

/// Acquire the shared cross-process exclusive lock serializing all `config.toml` mutations
/// (`space init`, `sync init*`, `sync disable`, `install --cursor-ssh-probe`, and `config import`).
pub fn lock_config_mutation(home: &Path) -> std::io::Result<ConfigLockGuard> {
    let lock_path = home.join("run").join("config.lock");
    crate::atomic_fs::acquire_exclusive_file_lock(&lock_path).map(ConfigLockGuard)
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::Mutex;

    pub(crate) static ENV_LOCK: Mutex<()> = Mutex::new(());

    pub(crate) fn restore_env(key: &str, val: Option<String>) {
        match val {
            Some(v) => std::env::set_var(key, v),
            None => std::env::remove_var(key),
        }
    }
}
