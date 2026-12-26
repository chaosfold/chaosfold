use std::collections::{BTreeMap, HashMap};
use std::path::{Path as FsPath, PathBuf};

#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) struct SshTarget {
    pub(super) user: Option<String>,
    pub(super) host: String,
    pub(super) port: Option<u16>,
}

fn is_safe_ssh_token(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('-')
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(decoded) = hex::decode(&bytes[i + 1..i + 3]) {
                out.push(decoded[0]);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

pub(super) fn parse_ssh_remote_authority(raw_auth: &str) -> Option<SshTarget> {
    let decoded = percent_decode(raw_auth.trim());
    let payload = decoded.strip_prefix("ssh-remote+")?;
    if let Ok(bytes) = hex::decode(payload) {
        if let Ok(obj) = serde_json::from_slice::<serde_json::Value>(&bytes) {
            let host = obj
                .get("hostName")
                .or_else(|| obj.get("host"))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| is_safe_ssh_token(s))
                .map(ToString::to_string)?;
            let user = obj
                .get("user")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| is_safe_ssh_token(s))
                .map(ToString::to_string);
            let port = obj
                .get("port")
                .and_then(|v| v.as_u64())
                .and_then(|p| u16::try_from(p).ok());
            return Some(SshTarget { user, host, port });
        }
    }
    let (user, host_port) = match payload.split_once('@') {
        Some((u, rest)) => {
            let clean_u = u.trim();
            if !is_safe_ssh_token(clean_u) {
                return None;
            }
            (Some(clean_u.to_string()), rest)
        }
        None => (None, payload),
    };
    let (host_str, port) = match host_port.rsplit_once(':') {
        Some((h, p_str)) => (h.trim(), Some(p_str.trim().parse::<u16>().ok()?)),
        None => (host_port.trim(), None),
    };
    if !is_safe_ssh_token(host_str) {
        return None;
    }
    Some(SshTarget {
        user,
        host: host_str.to_string(),
        port,
    })
}

pub(super) fn parse_vscode_remote_uri(uri: &str) -> Option<(SshTarget, String)> {
    let rest = uri.trim().strip_prefix("vscode-remote://")?;
    let (auth, raw_path) = rest.split_once('/')?;
    let target = parse_ssh_remote_authority(auth)?;
    let mut clean_path = format!("/{}", percent_decode(raw_path).trim_start_matches('/'));
    if clean_path.ends_with(".code-workspace") {
        clean_path = FsPath::new(&clean_path)
            .parent()
            .unwrap_or(FsPath::new("/"))
            .to_string_lossy()
            .to_string();
    }
    Some((target, clean_path))
}

type SshHostKey = (PathBuf, String, SshTarget);

#[derive(Default)]
struct SshProbeState {
    positive_by_file: HashMap<PathBuf, BTreeMap<String, Vec<String>>>,
    failed_hosts: HashMap<SshHostKey, std::time::Instant>,
}

fn ssh_probe_state() -> &'static std::sync::Mutex<SshProbeState> {
    static STATE: std::sync::OnceLock<std::sync::Mutex<SshProbeState>> =
        std::sync::OnceLock::new();
    STATE.get_or_init(|| std::sync::Mutex::new(SshProbeState::default()))
}

fn format_ssh_cache_entry_key(ssh_bin: &str, target: &SshTarget, remote_path: &str) -> String {
    format!(
        "{}|{}@{}:{}:{}",
        ssh_bin,
        target.user.as_deref().unwrap_or(""),
        target.host,
        target.port.unwrap_or(22),
        remote_path
    )
}

fn load_disk_ssh_cache(cache_file: &FsPath) -> BTreeMap<String, Vec<String>> {
    std::fs::read_to_string(cache_file)
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

fn save_disk_ssh_cache(cache_file: &FsPath, entries: &BTreeMap<String, Vec<String>>) {
    let text = serde_json::to_string_pretty(entries).unwrap_or_default();
    let _ = kernel_core::atomic_fs::atomic_write_bytes(cache_file, text.as_bytes());
}

fn record_ssh_failure(host_key: SshHostKey) {
    ssh_probe_state()
        .lock()
        .expect("ssh cache mutex")
        .failed_hosts
        .insert(host_key, std::time::Instant::now());
}

fn check_ssh_probe_cache(
    cache_file: &FsPath,
    entry_key: &str,
    host_key: &SshHostKey,
    negative_ttl_ms: u64,
) -> Option<Result<Vec<String>, ()>> {
    let mut st = ssh_probe_state().lock().expect("ssh cache mutex");
    let file_map = st
        .positive_by_file
        .entry(cache_file.to_path_buf())
        .or_insert_with(|| load_disk_ssh_cache(cache_file));
    if let Some(hit) = file_map.get(entry_key).cloned() {
        return Some(Ok(hit));
    }
    if let Some(failed_at) = st.failed_hosts.get(host_key) {
        if failed_at.elapsed() < std::time::Duration::from_millis(negative_ttl_ms) {
            return Some(Err(()));
        }
    }
    None
}

fn build_ssh_probe_command(
    ssh_bin: &str,
    target: &SshTarget,
    remote_path: &str,
) -> std::process::Command {
    let escaped = remote_path.replace('\'', "'\\''");
    let remote_script = format!(
        "cur='{}'; while [ -n \"$cur\" ] && [ \"$cur\" != '/' ]; do if [ -d \"$cur\" ]; then r=$(git -C \"$cur\" remote -v 2>/dev/null | awk '{{print $2}}' | sort -u); if [ -n \"$r\" ]; then printf '%s\\n' \"$r\"; exit 0; fi; fi; cur=$(dirname \"$cur\"); done",
        escaped
    );
    let dest = match &target.user {
        Some(u) => format!("{}@{}", u, target.host),
        None => target.host.clone(),
    };
    let mut cmd = std::process::Command::new(ssh_bin);
    cmd.args([
        "-n",
        "-o",
        "BatchMode=yes",
        "-o",
        "StrictHostKeyChecking=accept-new",
        "-o",
        "ConnectTimeout=3",
    ]);
    if let Some(p) = target.port {
        cmd.arg("-p").arg(p.to_string());
    }
    cmd.arg(&dest)
        .arg(&remote_script)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    cmd
}

fn wait_child_with_timeout(
    child: &mut std::process::Child,
    timeout_ms: u64,
) -> Option<std::process::ExitStatus> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
    loop {
        if let Some(st) = child.try_wait().ok().flatten() {
            return Some(st);
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
}

pub(super) fn run_ssh_git_probe(
    cache_file: &FsPath,
    ssh_bin: &str,
    target: &SshTarget,
    remote_path: &str,
    timeout_ms: u64,
    negative_ttl_ms: u64,
) -> Result<Vec<String>, ()> {
    let entry_key = format_ssh_cache_entry_key(ssh_bin, target, remote_path);
    let host_key = (cache_file.to_path_buf(), ssh_bin.to_string(), target.clone());
    if let Some(cached) = check_ssh_probe_cache(cache_file, &entry_key, &host_key, negative_ttl_ms)
    {
        return cached;
    }

    let mut cmd = build_ssh_probe_command(ssh_bin, target, remote_path);
    let Ok(mut child) = cmd.spawn() else {
        record_ssh_failure(host_key);
        return Err(());
    };
    let Some(status) = wait_child_with_timeout(&mut child, timeout_ms) else {
        record_ssh_failure(host_key);
        return Err(());
    };
    if !status.success() {
        record_ssh_failure(host_key);
        return Err(());
    }
    let mut stdout_buf = String::new();
    child.stdout.take().into_iter().for_each(|mut out| {
        use std::io::Read;
        let _ = out.read_to_string(&mut stdout_buf);
    });
    let remotes: Vec<String> = stdout_buf
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .collect();
    {
        let mut st = ssh_probe_state().lock().expect("ssh cache mutex");
        st.failed_hosts.remove(&host_key);
        let file_map = st
            .positive_by_file
            .entry(cache_file.to_path_buf())
            .or_default();
        file_map.insert(entry_key, remotes.clone());
        save_disk_ssh_cache(cache_file, file_map);
    }
    Ok(remotes)
}
