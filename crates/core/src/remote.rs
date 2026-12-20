use crate::config::normalize_allowed_host;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::io::{ErrorKind, Result};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct RemoteAccessState {
    pub provider: String, // "tailscale"
    pub mode: String,     // "https" | "tcp"
    pub url: String,
    pub local_port: u16,
    #[serde(default)]
    pub serve_port: u16,
    #[serde(default)]
    pub dns_name: String,
    #[serde(default)]
    pub https_only_hosts: Vec<String>,
    #[serde(default)]
    pub tcp_hosts: Vec<String>,
    #[serde(default)]
    pub updated_at: String,
}

impl RemoteAccessState {
    pub fn normalized_host_sets(&self) -> (HashSet<String>, HashSet<String>) {
        let mut https_only = HashSet::new();
        for raw in &self.https_only_hosts {
            if let Some(h) = normalize_allowed_host(raw) {
                https_only.insert(h);
            }
        }
        let mut tcp = HashSet::new();
        for raw in &self.tcp_hosts {
            if let Some(h) = normalize_allowed_host(raw) {
                tcp.insert(h);
            }
        }
        (https_only, tcp)
    }
}

pub fn remote_state_path(home: &Path) -> PathBuf {
    home.join("run").join("remote.state.json")
}

pub fn load_remote_state(home: &Path) -> Option<RemoteAccessState> {
    let raw = fs::read_to_string(remote_state_path(home)).ok()?;
    serde_json::from_str(&raw).ok()
}

pub fn save_remote_state(home: &Path, state: &RemoteAccessState) -> Result<()> {
    let path = remote_state_path(home);
    fs::create_dir_all(home.join("run"))?;
    let tmp = path.with_extension("json.tmp");
    let body = serde_json::to_string_pretty(state).expect("serialize RemoteAccessState");
    fs::write(&tmp, body)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
    }
    fs::rename(&tmp, &path)?;
    Ok(())
}

pub fn clear_remote_state(home: &Path) -> Result<()> {
    let path = remote_state_path(home);
    match fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_state_roundtrip_normalization_and_errors() {
        let dir = std::env::temp_dir().join(format!("cf-remote-test-{}", crate::models::new_ulid()));
        fs::create_dir_all(&dir).unwrap();
        assert!(load_remote_state(&dir).is_none());
        clear_remote_state(&dir).unwrap();

        let st = RemoteAccessState {
            provider: "tailscale".into(),
            mode: "https".into(),
            url: "https://node1.tailnet.ts.net".into(),
            local_port: 23653,
            serve_port: 443,
            dns_name: "node1.tailnet.ts.net".into(),
            https_only_hosts: vec![
                "https://Node1.Tailnet.TS.NET./".into(),
                "   ".into(),
            ],
            tcp_hosts: vec![
                "100.64.10.20".into(),
                "fd7a:115c::1".into(),
                "bad host name".into(),
            ],
            updated_at: "2026-02-02T00:00:00Z".into(),
        };
        save_remote_state(&dir, &st).unwrap();
        let loaded = load_remote_state(&dir).unwrap();
        assert_eq!(loaded, st);

        let (https_only, tcp) = loaded.normalized_host_sets();
        assert_eq!(https_only.len(), 1);
        assert!(https_only.contains("node1.tailnet.ts.net"));
        assert_eq!(tcp.len(), 2);
        assert!(tcp.contains("100.64.10.20"));
        assert!(tcp.contains("fd7a:115c::1"));

        // Corrupt JSON returns None cleanly
        fs::write(remote_state_path(&dir), "{bad-json").unwrap();
        assert!(load_remote_state(&dir).is_none());

        // Clear removes file cleanly
        clear_remote_state(&dir).unwrap();
        assert!(!remote_state_path(&dir).exists());

        // Error path: clear fails when remote.state.json is a directory
        fs::create_dir_all(remote_state_path(&dir)).unwrap();
        assert!(clear_remote_state(&dir).is_err());

        // Error path: save fails when run/ is a regular file
        let bad_home =
            std::env::temp_dir().join(format!("cf-remote-bad-{}", crate::models::new_ulid()));
        fs::create_dir_all(&bad_home).unwrap();
        fs::write(bad_home.join("run"), "not-a-dir").unwrap();
        assert!(save_remote_state(&bad_home, &st).is_err());

        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&bad_home);
    }
}
