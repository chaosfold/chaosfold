use std::path::{Path as FsPath, PathBuf};

pub(super) struct LocalTranscriptCandidate {
    pub(super) session_id: String,
    pub(super) host_hint: &'static str,
    pub(super) file_path: PathBuf,
    pub(super) embedded_cwd: Option<String>,
    pub(super) embedded_remotes: Vec<String>,
    pub(super) is_remote_ssh: bool,
    pub(super) blocked_remote_ssh: bool,
}

pub(super) fn non_empty_opt(raw: Option<&str>) -> Option<&str> {
    raw.map(str::trim).filter(|s| !s.is_empty())
}

pub(super) fn discover_antigravity_transcripts(brain_dir: &FsPath) -> Vec<LocalTranscriptCandidate> {
    let Ok(entries) = std::fs::read_dir(brain_dir) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let cid = entry.file_name().to_string_lossy().to_string();
        let t_file = path.join(".system_generated/logs/transcript.jsonl");
        if t_file.is_file() {
            found.push(LocalTranscriptCandidate {
                session_id: cid,
                host_hint: "antigravity",
                file_path: t_file,
                embedded_cwd: None,
                embedded_remotes: Vec::new(),
                is_remote_ssh: false,
                blocked_remote_ssh: false,
            });
        }
    }
    found.sort_by(|a, b| a.session_id.cmp(&b.session_id));
    found
}

pub(super) fn collect_jsonl_files_recursive(dir: &FsPath, max_depth: usize, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut items: Vec<(String, PathBuf)> = entries
        .flatten()
        .map(|e| (e.file_name().to_string_lossy().to_string(), e.path()))
        .collect();
    items.sort_by(|a, b| a.0.cmp(&b.0));
    for (_, path) in items {
        if path.is_dir() && max_depth > 0 {
            collect_jsonl_files_recursive(&path, max_depth - 1, out);
        } else if path.is_file() && path.extension().and_then(|e| e.to_str()) == Some("jsonl") {
            out.push(path);
        }
    }
}

fn derive_codex_fallback_sid(path: &FsPath) -> String {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("codex-session");
    // Strip `rollout-YYYY-MM-DDTHH-MM-SS-` (28 ASCII chars) when present.
    if stem.starts_with("rollout-") && stem.len() > 28 && stem.is_char_boundary(28) {
        stem[28..].to_string()
    } else {
        stem.to_string()
    }
}

pub(super) fn read_head_lines(path: &FsPath, max_lines: usize) -> Vec<String> {
    use std::io::Read;
    let mut buf = Vec::new();
    std::fs::File::open(path).into_iter().for_each(|f| {
        let _ = f.take(64 * 1024).read_to_end(&mut buf);
    });
    String::from_utf8_lossy(&buf)
        .lines()
        .take(max_lines)
        .map(ToString::to_string)
        .collect()
}

fn extract_codex_file_meta(path: &FsPath) -> (String, Option<String>, Vec<String>) {
    let mut sid = derive_codex_fallback_sid(path);
    let mut cwd = None;
    let mut remotes = Vec::new();
    for line in read_head_lines(path, 8) {
        let Ok(obj) = serde_json::from_str::<serde_json::Value>(line.trim()) else {
            continue;
        };
        if obj.get("type").and_then(|v| v.as_str()) == Some("session_meta") {
            let pl = &obj["payload"];
            if let Some(id) = pl
                .get("session_id")
                .or_else(|| pl.get("id"))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                sid = id.to_string();
            }
            cwd = pl
                .get("cwd")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);
            if let Some(repo_url) = pl
                .get("git")
                .and_then(|g| g.get("repository_url"))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                remotes.push(repo_url.to_string());
            }
            break;
        }
    }
    (sid, cwd, remotes)
}

pub(super) fn discover_codex_transcripts(codex_dir: &FsPath) -> Vec<LocalTranscriptCandidate> {
    let mut files = Vec::new();
    collect_jsonl_files_recursive(codex_dir, 3, &mut files);
    files
        .into_iter()
        .map(|file_path| {
            let (session_id, embedded_cwd, embedded_remotes) = extract_codex_file_meta(&file_path);
            LocalTranscriptCandidate {
                session_id,
                host_hint: "codex",
                file_path,
                embedded_cwd,
                embedded_remotes,
                is_remote_ssh: false,
                blocked_remote_ssh: false,
            }
        })
        .collect()
}

fn extract_claude_file_meta(path: &FsPath) -> (String, Option<String>) {
    let mut sid = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("claude-session")
        .to_string();
    let mut cwd = None;
    for line in read_head_lines(path, 8) {
        let Ok(obj) = serde_json::from_str::<serde_json::Value>(line.trim()) else {
            continue;
        };
        if let Some(id) = obj
            .get("sessionId")
            .or_else(|| obj.get("session_id"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            sid = id.to_string();
        }
        cwd = obj
            .get("cwd")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        if cwd.is_some() {
            break;
        }
    }
    (sid, cwd)
}

pub(super) fn discover_claude_transcripts(claude_dir: &FsPath) -> Vec<LocalTranscriptCandidate> {
    let mut files = Vec::new();
    collect_jsonl_files_recursive(claude_dir, 1, &mut files);
    files
        .into_iter()
        .map(|file_path| {
            let (session_id, embedded_cwd) = extract_claude_file_meta(&file_path);
            LocalTranscriptCandidate {
                session_id,
                host_hint: "claude-code",
                file_path,
                embedded_cwd,
                embedded_remotes: Vec::new(),
                is_remote_ssh: false,
                blocked_remote_ssh: false,
            }
        })
        .collect()
}

pub fn resolve_antigravity_brain_dir(override_dir: Option<&str>, home_dir: Option<&str>) -> PathBuf {
    if let Some(dir) = override_dir.map(str::trim).filter(|s| !s.is_empty()) {
        return PathBuf::from(dir);
    }
    PathBuf::from(home_dir.unwrap_or(".")).join(".gemini/antigravity/brain")
}

pub fn resolve_codex_sessions_dir(
    override_dir: Option<&str>,
    codex_home: Option<&str>,
    home_dir: Option<&str>,
) -> PathBuf {
    if let Some(dir) = override_dir.map(str::trim).filter(|s| !s.is_empty()) {
        return PathBuf::from(dir);
    }
    if let Some(ch) = codex_home.map(str::trim).filter(|s| !s.is_empty()) {
        return PathBuf::from(ch).join("sessions");
    }
    PathBuf::from(home_dir.unwrap_or(".")).join(".codex/sessions")
}

pub fn resolve_claude_projects_dir(
    override_dir: Option<&str>,
    claude_home: Option<&str>,
    home_dir: Option<&str>,
) -> PathBuf {
    if let Some(dir) = override_dir.map(str::trim).filter(|s| !s.is_empty()) {
        return PathBuf::from(dir);
    }
    if let Some(ch) = claude_home.map(str::trim).filter(|s| !s.is_empty()) {
        return PathBuf::from(ch).join("projects");
    }
    PathBuf::from(home_dir.unwrap_or(".")).join(".claude/projects")
}

pub fn resolve_cursor_projects_dir(override_dir: Option<&str>, home_dir: Option<&str>) -> PathBuf {
    if let Some(dir) = override_dir.map(str::trim).filter(|s| !s.is_empty()) {
        return PathBuf::from(dir);
    }
    PathBuf::from(home_dir.unwrap_or(".")).join(".cursor/projects")
}

pub fn resolve_cursor_user_dir(
    override_dir: Option<&str>,
    cursor_projects_override: Option<&str>,
    home_dir: Option<&str>,
) -> PathBuf {
    if let Some(dir) = override_dir.map(str::trim).filter(|s| !s.is_empty()) {
        return PathBuf::from(dir);
    }
    let base_home = if let Some(cp) = cursor_projects_override {
        FsPath::new(cp)
            .parent()
            .and_then(FsPath::parent)
            .unwrap_or(FsPath::new(cp))
            .to_path_buf()
    } else {
        PathBuf::from(home_dir.unwrap_or("."))
    };
    let mac_dir = base_home.join("Library/Application Support/Cursor/User");
    if mac_dir.is_dir() {
        mac_dir
    } else {
        base_home.join(".config/Cursor/User")
    }
}
