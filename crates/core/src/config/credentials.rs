use crate::branding::{DEFAULT_HOME_DIR_NAME, DEFAULT_SPACE_ID, ENV_HOME};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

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
    #[serde(default)]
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
        let body = toml::to_string_pretty(self).map_err(std::io::Error::other)?;
        crate::atomic_fs::atomic_write_bytes_secure(
            &home.join("credentials.toml"),
            body.as_bytes(),
        )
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
