use super::normalize_path_comparable;
use crate::config::try_expand_tilde_str_with_home;
use std::path::PathBuf;

fn strip_authority_host(authority: &str) -> &str {
    let host_port = authority
        .rsplit_once('@')
        .map(|(_, h)| h)
        .unwrap_or(authority);
    host_port
        .split_once(':')
        .map(|(h, _)| h)
        .unwrap_or(host_port)
}

fn wildcard_host_matches(pattern: &str, text: &str) -> bool {
    let p = pattern.as_bytes();
    let t = text.as_bytes();
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star_pi, mut star_ti) = (None::<usize>, 0usize);
    while ti < t.len() {
        if pi < p.len() && p[pi] == t[ti] {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == b'*' {
            star_pi = Some(pi);
            pi += 1;
            star_ti = ti;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == b'*' {
        pi += 1;
    }
    pi == p.len()
}

/// Normalize a Git remote URL or prefix pattern into lowercase `host[/path...]` (segment-boundary ready).
/// Accepts full URLs (`https://git.example.com/ai/repo.git`, `git@git.example.com:ai/repo.git`),
/// host-only prefixes (`git.example.com`), or host/org prefixes (`git.example.com/platform-eng/*`).
pub fn normalize_remote_prefix(raw: &str) -> Option<String> {
    let mut s = raw.trim();
    if s.is_empty() || s.starts_with('/') {
        return None;
    }
    if let Some(rest) = s.strip_prefix("project:") {
        s = rest.trim();
    }

    let (host, path) = if let Some(rest) = s
        .strip_prefix("https://")
        .or_else(|| s.strip_prefix("http://"))
        .or_else(|| s.strip_prefix("ssh://"))
        .or_else(|| s.strip_prefix("git://"))
    {
        match rest.split_once('/') {
            Some((authority, path)) => (strip_authority_host(authority), path),
            None => (strip_authority_host(rest), ""),
        }
    } else if let Some((left, path)) = s.split_once(':') {
        if left.contains('/') {
            let (authority, p) = s.split_once('/').expect("left contains /");
            (strip_authority_host(authority), p)
        } else {
            (strip_authority_host(left), path)
        }
    } else {
        match s.split_once('/') {
            Some((authority, path)) => (strip_authority_host(authority), path),
            None => (strip_authority_host(s), ""),
        }
    };

    let host_clean = host.trim().to_ascii_lowercase();
    if host_clean.trim_matches('*').is_empty() || host_clean.chars().any(char::is_whitespace) {
        return None;
    }

    let mut path_clean = path.trim().trim_start_matches('/').trim_end_matches('/');
    loop {
        if let Some(stripped) = path_clean.strip_suffix("/**") {
            path_clean = stripped.trim_end_matches('/');
        } else if let Some(stripped) = path_clean.strip_suffix("/*") {
            path_clean = stripped.trim_end_matches('/');
        } else if path_clean == "*" || path_clean == "**" {
            path_clean = "";
            break;
        } else {
            break;
        }
    }
    let path_clean = path_clean
        .strip_suffix(".git")
        .unwrap_or(path_clean)
        .trim_end_matches('/')
        .to_ascii_lowercase();

    if path_clean.is_empty() {
        Some(host_clean)
    } else {
        Some(format!("{}/{}", host_clean, path_clean))
    }
}

/// Segment-boundary prefix match with optional host glob (`*git.corp.example*`, `*.git.example.com`).
pub fn remote_matches_prefix(normalized_remote: &str, normalized_prefix: &str) -> bool {
    let (pat_host, pat_path) = normalized_prefix
        .split_once('/')
        .unwrap_or((normalized_prefix, ""));
    if pat_host.contains('*') {
        let (rem_host, rem_path) = normalized_remote
            .split_once('/')
            .unwrap_or((normalized_remote, ""));
        if !wildcard_host_matches(pat_host, rem_host) {
            return false;
        }
        if pat_path.is_empty() {
            return true;
        }
        return !rem_path.is_empty() && remote_matches_prefix(rem_path, pat_path);
    }
    if normalized_remote == normalized_prefix {
        return true;
    }
    normalized_remote
        .strip_prefix(normalized_prefix)
        .map(|rest| rest.starts_with('/'))
        .unwrap_or(false)
}

/// Normalize a local path rule (`~/work/corp/**`, `/Volumes/Work/repo`) to a comparable directory prefix.
pub fn normalize_path_pattern(raw: &str, user_home: Option<&str>) -> Option<PathBuf> {
    let mut s = raw.trim();
    if s.is_empty() {
        return None;
    }
    loop {
        if s.len() > 1 && s.ends_with('/') {
            s = s.trim_end_matches('/');
        } else if let Some(stripped) = s.strip_suffix("/**") {
            s = stripped;
        } else if let Some(stripped) = s.strip_suffix("/*") {
            s = stripped;
        } else {
            break;
        }
    }
    if s.is_empty() {
        return None;
    }
    let expanded = try_expand_tilde_str_with_home(s, user_home).ok()?;
    Some(normalize_path_comparable(&expanded))
}
