use super::discover::{
    collect_jsonl_files_recursive, read_head_lines, resolve_cursor_user_dir,
    LocalTranscriptCandidate,
};
use super::ssh_probe::{
    parse_ssh_remote_authority, parse_vscode_remote_uri, run_ssh_git_probe, SshTarget,
};
use crate::state::AppState;
use std::collections::HashMap;
use std::path::{Path as FsPath, PathBuf};

fn extract_cursor_file_cwd(path: &FsPath) -> Option<String> {
    for line in read_head_lines(path, 12) {
        let Ok(obj) = serde_json::from_str::<serde_json::Value>(line.trim()) else {
            continue;
        };
        for item in obj["message"]["content"].as_array().into_iter().flatten() {
            if let Some(wd) = item["input"]["working_directory"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return Some(wd.to_string());
            }
        }
    }
    None
}

fn extract_cursor_project_terminal_cwd(proj_dir: &FsPath) -> Option<String> {
    let mut files = Vec::new();
    if let Ok(entries) = std::fs::read_dir(proj_dir.join("terminals")) {
        for e in entries.flatten() {
            let p = e.path();
            if p.is_file() {
                files.push((e.file_name().to_string_lossy().to_string(), p));
            }
        }
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    for (_, tf) in files {
        for line in read_head_lines(&tf, 10) {
            if let Some(rest) = line.trim().strip_prefix("cwd:") {
                let val = rest.trim().trim_matches('"').trim_matches('\'').trim();
                if !val.is_empty() {
                    return Some(val.to_string());
                }
            }
        }
    }
    None
}

fn decode_cursor_project_slug(slug: &str) -> Option<String> {
    let clean = slug.trim().trim_start_matches('-');
    if clean.is_empty()
        || clean == "empty-window"
        || clean.starts_with('.')
        || clean.chars().all(|c| c.is_ascii_digit())
    {
        return None;
    }
    let segs: Vec<&str> = clean.split('-').filter(|s| !s.is_empty()).collect();
    let mut cur = PathBuf::from("/");
    let mut i = 0usize;
    while i < segs.len() {
        let mut matched_end = i;
        for j in ((i + 1)..segs.len()).rev() {
            let cand = segs[i..=j].join("-");
            if cur.join(&cand).exists() {
                matched_end = j;
                break;
            }
        }
        cur.push(segs[i..=matched_end].join("-"));
        i = matched_end + 1;
    }
    Some(cur.to_string_lossy().to_string())
}

struct CursorSessionLocation {
    path: String,
    is_remote: bool,
    ssh_target: Option<SshTarget>,
}

#[derive(Default)]
struct CursorWorkspaceIndex {
    by_composer: HashMap<String, CursorSessionLocation>,
    remote_folders: Vec<(String, SshTarget)>,
}

fn populate_composer_headers(
    state_db: &FsPath,
    out: &mut HashMap<String, CursorSessionLocation>,
) -> Option<()> {
    kernel_store::visit_cursor_composer_headers(state_db, |cid, raw_val| {
        let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw_val) else {
            return;
        };
        let uri = &val["workspaceIdentifier"]["uri"];
        let path = uri["path"].as_str().map(str::trim).unwrap_or("");
        let is_remote = uri["scheme"].as_str() == Some("vscode-remote");
        if path.is_empty() && !is_remote {
            return;
        }
        let ssh_target = if is_remote {
            uri["authority"].as_str().and_then(parse_ssh_remote_authority)
        } else {
            None
        };
        out.insert(
            cid,
            CursorSessionLocation {
                path: path.to_string(),
                is_remote,
                ssh_target,
            },
        );
    })
    .ok()
}

fn load_cursor_workspace_index(cursor_user_dir: &FsPath) -> CursorWorkspaceIndex {
    let mut idx = CursorWorkspaceIndex::default();
    let state_db = cursor_user_dir.join("globalStorage/state.vscdb");
    if state_db.is_file() {
        let _ = populate_composer_headers(&state_db, &mut idx.by_composer);
    }

    if let Ok(entries) = std::fs::read_dir(cursor_user_dir.join("workspaceStorage")) {
        for e in entries.flatten() {
            let wj = e.path().join("workspace.json");
            let Ok(raw) = std::fs::read_to_string(&wj) else {
                continue;
            };
            let Ok(obj) = serde_json::from_str::<serde_json::Value>(&raw) else {
                continue;
            };
            let Some(uri_str) = obj["folder"]
                .as_str()
                .or_else(|| obj["workspace"].as_str())
            else {
                continue;
            };
            if let Some((target, remote_path)) = parse_vscode_remote_uri(uri_str) {
                idx.remote_folders.push((remote_path, target));
            }
        }
    }
    idx.remote_folders
        .sort_by(|a, b| b.0.len().cmp(&a.0.len()).then(a.0.cmp(&b.0)));
    idx
}

fn match_remote_folder_prefix(
    remote_folders: &[(String, SshTarget)],
    cwd: &str,
) -> Option<SshTarget> {
    if FsPath::new(cwd).exists() {
        return None;
    }
    for (folder, target) in remote_folders {
        if folder != "/"
            && (cwd == folder
                || cwd
                    .strip_prefix(folder.as_str())
                    .is_some_and(|rest| rest.starts_with('/')))
        {
            return Some(target.clone());
        }
    }
    None
}

fn derive_cursor_projects_from_transcript(tp: &FsPath) -> Option<String> {
    use std::ffi::OsStr;
    for anc in tp.ancestors() {
        if anc.file_name() == Some(OsStr::new("projects"))
            && anc.parent().and_then(FsPath::file_name) == Some(OsStr::new(".cursor"))
        {
            return Some(anc.to_string_lossy().to_string());
        }
    }
    None
}

pub fn is_cursor_remote_ssh_hook_session(
    session_id: &str,
    raw_cwd: &str,
    transcript_path: Option<&str>,
) -> bool {
    let trimmed_cwd = raw_cwd.trim();
    if trimmed_cwd.starts_with("vscode-remote://") {
        return true;
    }
    let tp_projects = transcript_path
        .map(FsPath::new)
        .and_then(derive_cursor_projects_from_transcript);
    let home = std::env::var("HOME").ok();
    let cursor_user_dir = resolve_cursor_user_dir(None, tp_projects.as_deref(), home.as_deref());
    let ws_index = load_cursor_workspace_index(&cursor_user_dir);
    if let Some(loc) = ws_index.by_composer.get(session_id) {
        return loc.is_remote;
    }
    let cand_cwd = if !trimmed_cwd.is_empty() {
        Some(trimmed_cwd.to_string())
    } else {
        transcript_path
            .map(FsPath::new)
            .and_then(extract_cursor_file_cwd)
    };
    match cand_cwd {
        Some(cwd) => match_remote_folder_prefix(&ws_index.remote_folders, &cwd).is_some(),
        None => false,
    }
}

pub(super) struct CursorProbeConfig<'a> {
    pub(super) enabled: bool,
    pub(super) ssh_bin: &'a str,
    pub(super) timeout_ms: u64,
    pub(super) negative_ttl_ms: u64,
}

fn build_cursor_candidate(
    state: &AppState,
    ws_index: &CursorWorkspaceIndex,
    proj_cwd: Option<&str>,
    file_path: PathBuf,
    probe_cache_file: &FsPath,
    probe: &CursorProbeConfig<'_>,
) -> LocalTranscriptCandidate {
    let session_id = file_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("cursor-session")
        .to_string();
    let composer_loc = ws_index.by_composer.get(&session_id);
    let embedded_cwd = composer_loc
        .and_then(|l| (!l.path.is_empty()).then(|| l.path.clone()))
        .or_else(|| extract_cursor_file_cwd(&file_path))
        .or_else(|| proj_cwd.map(ToString::to_string));
    let ssh_target = composer_loc
        .and_then(|l| l.ssh_target.clone())
        .or_else(|| {
            embedded_cwd
                .as_deref()
                .and_then(|cwd| match_remote_folder_prefix(&ws_index.remote_folders, cwd))
        });
    let is_remote_ssh = composer_loc.is_some_and(|l| l.is_remote) || ssh_target.is_some();
    let already_routed = if is_remote_ssh {
        state
            .registry
            .verified_route_space_for_session(&session_id)
            .is_some()
    } else {
        state.registry.owner_space_for_session(&session_id).is_some()
    };
    let (embedded_remotes, blocked_remote_ssh) = if !is_remote_ssh {
        (Vec::new(), false)
    } else if !probe.enabled {
        // `cursor_ssh_probe = false`: never probe SSH and NEVER upload Remote-SSH Layer 0 to ANY space (including `default`).
        (Vec::new(), true)
    } else if already_routed {
        (Vec::new(), false)
    } else if let (Some(target), Some(remote_cwd)) = (ssh_target, embedded_cwd.as_deref()) {
        match run_ssh_git_probe(
            probe_cache_file,
            probe.ssh_bin,
            &target,
            remote_cwd,
            probe.timeout_ms,
            probe.negative_ttl_ms,
        ) {
            Ok(remotes) if !remotes.is_empty() => (remotes, false),
            _ => (Vec::new(), true),
        }
    } else {
        (Vec::new(), true)
    };
    LocalTranscriptCandidate {
        session_id,
        host_hint: "cursor",
        file_path,
        embedded_cwd,
        embedded_remotes,
        is_remote_ssh,
        blocked_remote_ssh,
    }
}

pub(super) fn discover_cursor_transcripts(
    state: &AppState,
    cursor_dir: &FsPath,
    cursor_user_dir: &FsPath,
    probe: &CursorProbeConfig<'_>,
) -> Vec<LocalTranscriptCandidate> {
    let Ok(entries) = std::fs::read_dir(cursor_dir) else {
        return Vec::new();
    };
    let probe_cache_file = state.registry.global_home().join("run/ssh_probe_cache.json");
    let ws_index = load_cursor_workspace_index(cursor_user_dir);
    let mut proj_dirs: Vec<(String, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            p.is_dir()
                .then(|| (e.file_name().to_string_lossy().to_string(), p))
        })
        .collect();
    proj_dirs.sort_by(|a, b| a.0.cmp(&b.0));

    let mut out = Vec::new();
    for (proj_slug, proj_dir) in proj_dirs {
        let at_dir = proj_dir.join("agent-transcripts");
        let mut files = Vec::new();
        collect_jsonl_files_recursive(&at_dir, 1, &mut files);
        if files.is_empty() {
            continue;
        }
        let proj_cwd = extract_cursor_project_terminal_cwd(&proj_dir)
            .or_else(|| decode_cursor_project_slug(&proj_slug));
        for file_path in files {
            out.push(build_cursor_candidate(
                state,
                &ws_index,
                proj_cwd.as_deref(),
                file_path,
                &probe_cache_file,
                probe,
            ));
        }
    }
    out
}
