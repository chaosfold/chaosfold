use kernel_core::config::Config;
use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::sync::Arc;

pub const MAX_ACTIVE_PAIR_CODES: usize = 16;

#[derive(Debug, Clone, Default)]
pub struct AllowedHostsPolicy {
    pub http_and_https: HashSet<String>,
    pub https_only: HashSet<String>,
}

impl AllowedHostsPolicy {
    pub fn load(global_home: &Path) -> Self {
        let mut http_and_https = Config::load_or_default(global_home).normalized_allowed_hosts();
        let mut https_only = HashSet::new();
        if let Some(remote) = kernel_core::remote::load_remote_state(global_home) {
            let (h_only, tcp_h) = remote.normalized_host_sets();
            https_only.extend(h_only);
            http_and_https.extend(tcp_h);
        }
        Self {
            http_and_https,
            https_only,
        }
    }

    pub fn allows_host(&self, host: &str) -> bool {
        self.http_and_https.contains(host) || self.https_only.contains(host)
    }

    pub fn allows_origin(&self, is_https: bool, host: &str) -> bool {
        if is_https {
            self.allows_host(host)
        } else {
            self.http_and_https.contains(host)
        }
    }
}

pub(super) struct AllowedHostsCacheInner {
    pub(super) last_checked_sec: u64,
    pub(super) last_config_mtime: Option<std::time::SystemTime>,
    pub(super) last_remote_mtime: Option<std::time::SystemTime>,
    pub(super) policy: Arc<AllowedHostsPolicy>,
}

pub(super) fn path_mtime(path: &Path) -> Option<std::time::SystemTime> {
    match fs::metadata(path) {
        Ok(meta) => meta.modified().ok(),
        Err(_) => None,
    }
}

pub(super) fn unix_now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
