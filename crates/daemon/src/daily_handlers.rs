use crate::handlers::{
    actor_from_headers, err_resp, guard_fields_mut, guard_vec_mut, if_match_from_headers,
    mark_persisted_from_headers, resolve_active_scope, resolve_read_scope, revision_conflict_resp,
};
use crate::state::{AppState, SpaceState};
use axum::extract::{Path, Query};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{Duration, Utc};
use kernel_core::branding::DEFAULT_SPACE_ID;
use kernel_core::models::now_utc_rfc3339;
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_store::daily::{default_local_tz_offset_minutes, make_tz_offset, resolve_date_spec};
use kernel_store::{RevisionCheck, RevisionTarget};
use serde::Deserialize;
use serde_json::json;
use std::collections::HashMap;
use std::path::{Path as FsPath, PathBuf};

fn parse_tz_offset(q: &HashMap<String, String>) -> i32 {
    q.get("tz_offset")
        .and_then(|s| s.parse::<i32>().ok())
        .unwrap_or_else(default_local_tz_offset_minutes)
}

/// `GET /api/v1/daily?days=30&from=YYYY-MM-DD&to=YYYY-MM-DD&tz_offset=0&scope=all`
pub async fn list_daily(
    SpaceState(state): SpaceState,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let tz_offset = parse_tz_offset(&q);
    let (_, scope_filter) =
        resolve_read_scope(&state, &headers, q.get("scope").map(|s| s.as_str()), true);

    let now_utc = Utc::now();
    let tz = make_tz_offset(tz_offset);
    let local_today = now_utc.with_timezone(&tz).date_naive();

    let (from_date, to_date) = if let Some(from_raw) = q.get("from").filter(|s| !s.trim().is_empty()) {
        let to_raw = q.get("to").map(|s| s.as_str()).unwrap_or("");
        let spec = if to_raw.trim().is_empty() {
            format!("{}..today", from_raw.trim())
        } else {
            format!("{}..{}", from_raw.trim(), to_raw.trim())
        };
        match resolve_date_spec(&spec, tz_offset, now_utc) {
            Ok(pair) => pair,
            Err(e) => return err_resp(StatusCode::BAD_REQUEST, e.to_string()),
        }
    } else {
        let days = q
            .get("days")
            .and_then(|s| s.parse::<i64>().ok())
            .unwrap_or(30)
            .clamp(1, 365);
        let from_d = local_today - Duration::days(days - 1);
        (
            from_d.format("%Y-%m-%d").to_string(),
            local_today.format("%Y-%m-%d").to_string(),
        )
    };

    match state
        .store
        .daily_rollup(&from_date, &to_date, tz_offset, &scope_filter, false)
    {
        Ok(days) => Json(json!({
            "from_date": from_date,
            "to_date": to_date,
            "tz_offset_minutes": tz_offset,
            "days": days,
        }))
        .into_response(),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

/// `GET /api/v1/daily/{date}?to=YYYY-MM-DD&tz_offset=120&scope=all`
pub async fn get_daily(
    SpaceState(state): SpaceState,
    headers: HeaderMap,
    Path(date_spec): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let tz_offset = parse_tz_offset(&q);
    let (_, scope_filter) =
        resolve_read_scope(&state, &headers, q.get("scope").map(|s| s.as_str()), true);

    let full_spec = match q.get("to").map(|s| s.trim()).filter(|s| !s.is_empty()) {
        Some(to_part) if !date_spec.contains("..") => format!("{}..{}", date_spec.trim(), to_part),
        _ => date_spec,
    };

    let (from_date, to_date) = match resolve_date_spec(&full_spec, tz_offset, Utc::now()) {
        Ok(pair) => pair,
        Err(e) => return err_resp(StatusCode::BAD_REQUEST, e.to_string()),
    };

    match state
        .store
        .daily_detail(&from_date, &to_date, tz_offset, &scope_filter, false)
    {
        Ok(detail) => Json(detail).into_response(),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[derive(Deserialize)]
pub struct UpsertDailyNoteBody {
    pub headline: Option<String>,
    pub summary: Option<String>,
    pub user_notes: Option<String>,
    pub highlights: Option<Vec<String>>,
    pub tags: Option<Vec<String>>,
    pub scope_id: Option<String>,
    pub tz_offset: Option<i32>,
    pub expected_revision: Option<String>,
}

/// `PUT /api/v1/daily/{date}`
pub async fn upsert_daily_note(
    SpaceState(state): SpaceState,
    headers: HeaderMap,
    Path(date_spec): Path<String>,
    Json(req): Json<UpsertDailyNoteBody>,
) -> Response {
    let tz_offset = req.tz_offset.unwrap_or_else(default_local_tz_offset_minutes);
    let (from_date, to_date) = match resolve_date_spec(&date_spec, tz_offset, Utc::now()) {
        Ok(pair) => pair,
        Err(e) => return err_resp(StatusCode::BAD_REQUEST, e.to_string()),
    };
    if from_date != to_date {
        return err_resp(
            StatusCode::BAD_REQUEST,
            "daily note must target a single calendar date (e.g. YYYY-MM-DD, today, yesterday)",
        );
    }

    let expected_rev = if_match_from_headers(&headers).or(req.expected_revision.clone());
    let existing = state.store.get_daily_note(&from_date).ok().flatten();
    let mut headline = req
        .headline
        .unwrap_or_else(|| existing.as_ref().map(|n| n.headline.clone()).unwrap_or_default());
    let mut summary = req
        .summary
        .unwrap_or_else(|| existing.as_ref().map(|n| n.summary.clone()).unwrap_or_default());
    let mut user_notes = req
        .user_notes
        .unwrap_or_else(|| existing.as_ref().map(|n| n.user_notes.clone()).unwrap_or_default());
    let mut highlights = req
        .highlights
        .unwrap_or_else(|| existing.as_ref().map(|n| n.highlights.clone()).unwrap_or_default());
    let mut tags = req
        .tags
        .unwrap_or_else(|| existing.as_ref().map(|n| n.tags.clone()).unwrap_or_default());

    if let Err(resp) =
        guard_fields_mut(&state, &mut [&mut headline, &mut summary, &mut user_notes])
            .and_then(|_| guard_vec_mut(&state, &mut highlights))
            .and_then(|_| guard_vec_mut(&state, &mut tags))
    {
        return resp;
    }

    let write_scope = req
        .scope_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .unwrap_or_else(|| resolve_active_scope(&state, &headers));

    let actor = actor_from_headers(&headers, "daily_note");
    let now = now_utc_rfc3339();
    let op = OpPayload::DailyNoteUpsert {
        date: from_date.clone(),
        headline,
        summary,
        user_notes,
        highlights,
        tags,
        timestamp: now,
    };
    let rev_check = expected_rev.map(|expected_revision| RevisionCheck {
        target: RevisionTarget::DailyNote(from_date.clone()),
        expected_revision,
    });
    if let Err(e) = state
        .store
        .commit_ops_checked(actor, Some(&write_scope), vec![op], rev_check.as_ref())
    {
        if let Some(resp) = revision_conflict_resp(
            &e,
            json!(state.store.get_daily_note(&from_date).ok().flatten()),
        ) {
            return resp;
        }
        return err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    }
    mark_persisted_from_headers(&state, &headers);
    let saved = state.store.get_daily_note(&from_date).ok().flatten();
    let rev = saved.as_ref().map(|n| n.revision.clone());
    state.emit("daily_note_updated", &from_date, None, rev);
    Json(json!({ "ok": true, "note": saved })).into_response()
}

/// Spawn non-blocking incremental Layer 0 transcript ingest from a hook event (`SessionStart` / `Stop`).
pub fn spawn_bg_transcript_ingest(
    state: AppState,
    transcript_path: Option<String>,
    session_id: String,
    host: String,
    cwd: String,
    workstream_id: Option<String>,
) {
    let Some(tp) = transcript_path.filter(|s| !s.trim().is_empty()) else {
        return;
    };
    let path_buf = PathBuf::from(&tp);
    if !path_buf.is_file() {
        return;
    }
    tokio::spawn(async move {
        if state
            .registry
            .owner_space_for_session(&session_id)
            .is_some_and(|owner| owner != state.space)
        {
            return;
        }
        let actor = ActorRef {
            kind: "hook".into(),
            client: host,
            session_id: Some(session_id.clone()),
        };
        if let Some(rep) = state
            .store
            .ingest_transcript_file(
                &path_buf,
                "auto",
                Some(&session_id),
                workstream_id.as_deref(),
                &cwd,
                &cwd,
                actor,
            )
            .ok()
            .filter(|r| !r.skipped && r.new_turns > 0)
        {
            state.emit("transcript_ingested", &rep.session_id, workstream_id, None);
        }
    });
}

#[derive(Deserialize, Default)]
pub struct SyncLocalTranscriptsBody {
    pub brain_dir: Option<String>,
    pub codex_sessions_dir: Option<String>,
    pub claude_projects_dir: Option<String>,
    pub cursor_projects_dir: Option<String>,
    pub cursor_user_dir: Option<String>,
    pub ssh_probe: Option<bool>,
    pub ssh_timeout_ms: Option<u64>,
    pub ssh_negative_ttl_ms: Option<u64>,
}

struct LocalTranscriptCandidate {
    session_id: String,
    host_hint: &'static str,
    file_path: PathBuf,
    embedded_cwd: Option<String>,
    embedded_remotes: Vec<String>,
    is_remote_ssh: bool,
    blocked_remote_ssh: bool,
}

fn discover_antigravity_transcripts(brain_dir: &FsPath) -> Vec<LocalTranscriptCandidate> {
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

fn collect_jsonl_files_recursive(dir: &FsPath, max_depth: usize, out: &mut Vec<PathBuf>) {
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

fn read_head_lines(path: &FsPath, max_lines: usize) -> Vec<String> {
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

fn discover_codex_transcripts(codex_dir: &FsPath) -> Vec<LocalTranscriptCandidate> {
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

fn discover_claude_transcripts(claude_dir: &FsPath) -> Vec<LocalTranscriptCandidate> {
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

#[derive(Clone, PartialEq, Eq, Hash)]
struct SshTarget {
    user: Option<String>,
    host: String,
    port: Option<u16>,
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

fn parse_ssh_remote_authority(raw_auth: &str) -> Option<SshTarget> {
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

fn parse_vscode_remote_uri(uri: &str) -> Option<(SshTarget, String)> {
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

fn map_composer_header_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<(String, String)> {
    Ok((r.get(0)?, r.get(1)?))
}

fn populate_composer_headers(
    state_db: &FsPath,
    out: &mut HashMap<String, CursorSessionLocation>,
) -> Option<()> {
    let flags =
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = rusqlite::Connection::open_with_flags(state_db, flags).ok()?;
    let _ = conn.busy_timeout(std::time::Duration::from_millis(200));
    let mut stmt = conn.prepare("SELECT composerId, value FROM composerHeaders").ok()?;
    let rows = stmt.query_map([], map_composer_header_row).ok()?;
    for (cid, raw_val) in rows.flatten() {
        let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw_val) else {
            continue;
        };
        let uri = &val["workspaceIdentifier"]["uri"];
        let path = uri["path"].as_str().map(str::trim).unwrap_or("");
        let is_remote = uri["scheme"].as_str() == Some("vscode-remote");
        if path.is_empty() && !is_remote {
            continue;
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
    }
    Some(())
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

type SshHostKey = (PathBuf, String, SshTarget);

#[derive(Default)]
struct SshProbeState {
    positive_by_file: HashMap<PathBuf, std::collections::BTreeMap<String, Vec<String>>>,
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

fn load_disk_ssh_cache(cache_file: &FsPath) -> std::collections::BTreeMap<String, Vec<String>> {
    std::fs::read_to_string(cache_file)
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

fn save_disk_ssh_cache(
    cache_file: &FsPath,
    entries: &std::collections::BTreeMap<String, Vec<String>>,
) {
    let _ = std::fs::create_dir_all(cache_file.parent().unwrap_or(FsPath::new(".")));
    let tmp = cache_file.with_extension(format!("tmp-{}", ulid::Ulid::new()));
    let text = serde_json::to_string_pretty(entries).unwrap_or_default();
    let _ = std::fs::write(&tmp, text).and_then(|()| std::fs::rename(&tmp, cache_file));
}

fn record_ssh_failure(host_key: SshHostKey) {
    ssh_probe_state()
        .lock()
        .expect("ssh cache mutex")
        .failed_hosts
        .insert(host_key, std::time::Instant::now());
}

fn run_ssh_git_probe(
    cache_file: &FsPath,
    ssh_bin: &str,
    target: &SshTarget,
    remote_path: &str,
    timeout_ms: u64,
    negative_ttl_ms: u64,
) -> Result<Vec<String>, ()> {
    let entry_key = format_ssh_cache_entry_key(ssh_bin, target, remote_path);
    let host_key = (cache_file.to_path_buf(), ssh_bin.to_string(), target.clone());
    {
        let mut st = ssh_probe_state().lock().expect("ssh cache mutex");
        let file_map = st
            .positive_by_file
            .entry(cache_file.to_path_buf())
            .or_insert_with(|| load_disk_ssh_cache(cache_file));
        if let Some(hit) = file_map.get(&entry_key).cloned() {
            return Ok(hit);
        }
        if let Some(failed_at) = st.failed_hosts.get(&host_key) {
            if failed_at.elapsed() < std::time::Duration::from_millis(negative_ttl_ms) {
                return Err(());
            }
        }
    }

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

    let Ok(mut child) = cmd.spawn() else {
        record_ssh_failure(host_key);
        return Err(());
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
    let status = loop {
        if let Some(st) = child.try_wait().ok().flatten() {
            break st;
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            record_ssh_failure(host_key);
            return Err(());
        }
        std::thread::sleep(std::time::Duration::from_millis(15));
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

fn discover_cursor_transcripts(
    state: &AppState,
    cursor_dir: &FsPath,
    cursor_user_dir: &FsPath,
    ssh_probe_enabled: bool,
    ssh_bin: &str,
    ssh_timeout_ms: u64,
    ssh_negative_ttl_ms: u64,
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
            let session_id = file_path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("cursor-session")
                .to_string();
            let composer_loc = ws_index.by_composer.get(&session_id);
            let embedded_cwd = composer_loc
                .and_then(|l| (!l.path.is_empty()).then(|| l.path.clone()))
                .or_else(|| extract_cursor_file_cwd(&file_path))
                .or_else(|| proj_cwd.clone());
            let ssh_target = composer_loc
                .and_then(|l| l.ssh_target.clone())
                .or_else(|| {
                    embedded_cwd
                        .as_deref()
                        .and_then(|cwd| match_remote_folder_prefix(&ws_index.remote_folders, cwd))
                });
            let is_remote_ssh = composer_loc.is_some_and(|l| l.is_remote) || ssh_target.is_some();
            let already_routed = if is_remote_ssh {
                state.registry.verified_route_space_for_session(&session_id).is_some()
            } else {
                state.registry.owner_space_for_session(&session_id).is_some()
            };
            let (embedded_remotes, blocked_remote_ssh) = if !is_remote_ssh {
                (Vec::new(), false)
            } else if !ssh_probe_enabled {
                // `cursor_ssh_probe = false`: never probe SSH and NEVER upload Remote-SSH Layer 0 to ANY space (including `default`).
                (Vec::new(), true)
            } else if already_routed {
                (Vec::new(), false)
            } else if let (Some(target), Some(remote_cwd)) = (ssh_target, embedded_cwd.as_deref()) {
                match run_ssh_git_probe(
                    &probe_cache_file,
                    ssh_bin,
                    &target,
                    remote_cwd,
                    ssh_timeout_ms,
                    ssh_negative_ttl_ms,
                ) {
                    Ok(remotes) if !remotes.is_empty() => (remotes, false),
                    _ => (Vec::new(), true),
                }
            } else {
                (Vec::new(), true)
            };
            out.push(LocalTranscriptCandidate {
                session_id,
                host_hint: "cursor",
                file_path,
                embedded_cwd,
                embedded_remotes,
                is_remote_ssh,
                blocked_remote_ssh,
            });
        }
    }
    out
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

fn non_empty_opt(raw: Option<&str>) -> Option<&str> {
    raw.map(str::trim).filter(|s| !s.is_empty())
}

/// `POST /api/v1/transcripts/sync-local`
/// Incrementally scans local Antigravity (`brain/`), Codex (`~/.codex/sessions`), Claude Code
/// (`~/.claude/projects`), and Cursor (`~/.cursor/projects` + Remote-SSH `state.vscdb` git probe)
/// transcripts and archives new turns into Layer 0 `transcript_sessions` with strict per-space
/// CWD & git-remote isolation.
pub async fn sync_local_transcripts(
    SpaceState(state): SpaceState,
    headers: HeaderMap,
    body: Option<Json<SyncLocalTranscriptsBody>>,
) -> Response {
    let req = body.map(|b| b.0).unwrap_or_default();
    let home = std::env::var("HOME").ok();
    let codex_home = std::env::var("CODEX_HOME").ok();
    let claude_home = std::env::var("CLAUDE_CONFIG_DIR").ok();
    let result = tokio::task::spawn_blocking(move || {
        run_sync_local_transcripts(
            &state,
            &headers,
            req,
            home.as_deref(),
            codex_home.as_deref(),
            claude_home.as_deref(),
        )
    })
    .await
    .expect("sync_local_transcripts blocking task");
    Json(result).into_response()
}

pub fn run_sync_local_transcripts(
    state: &AppState,
    headers: &HeaderMap,
    req: SyncLocalTranscriptsBody,
    home: Option<&str>,
    codex_home: Option<&str>,
    claude_home: Option<&str>,
) -> serde_json::Value {
    run_sync_local_transcripts_with_ssh_bin(state, headers, req, home, codex_home, claude_home, "ssh")
}

pub fn run_sync_local_transcripts_with_ssh_bin(
    state: &AppState,
    headers: &HeaderMap,
    req: SyncLocalTranscriptsBody,
    home: Option<&str>,
    codex_home: Option<&str>,
    claude_home: Option<&str>,
    ssh_bin: &str,
) -> serde_json::Value {
    let brain_override = non_empty_opt(req.brain_dir.as_deref());
    let codex_override = non_empty_opt(req.codex_sessions_dir.as_deref());
    let claude_override = non_empty_opt(req.claude_projects_dir.as_deref());
    let cursor_override = non_empty_opt(req.cursor_projects_dir.as_deref());
    let cursor_user_override = non_empty_opt(req.cursor_user_dir.as_deref());
    let cfg = kernel_core::config::Config::load_or_default(state.registry.global_home());
    let ssh_probe_enabled = req.ssh_probe.unwrap_or(cfg.transcripts.cursor_ssh_probe);
    let ssh_bin = non_empty_opt(Some(ssh_bin)).unwrap_or("ssh");
    let ssh_timeout_ms = req.ssh_timeout_ms.unwrap_or(3_500).clamp(10, 10_000);
    let ssh_negative_ttl_ms = req.ssh_negative_ttl_ms.unwrap_or(300_000);
    let has_override = brain_override.is_some()
        || codex_override.is_some()
        || claude_override.is_some()
        || cursor_override.is_some();

    let brain_dir = resolve_antigravity_brain_dir(brain_override, home);
    let codex_dir = resolve_codex_sessions_dir(codex_override, codex_home, home);
    let claude_dir = resolve_claude_projects_dir(claude_override, claude_home, home);
    let cursor_dir = resolve_cursor_projects_dir(cursor_override, home);
    let cursor_user_dir = resolve_cursor_user_dir(cursor_user_override, cursor_override, home);

    let mut candidates = Vec::new();
    if !has_override || brain_override.is_some() {
        candidates.extend(discover_antigravity_transcripts(&brain_dir));
    }
    if !has_override || codex_override.is_some() {
        candidates.extend(discover_codex_transcripts(&codex_dir));
    }
    if !has_override || claude_override.is_some() {
        candidates.extend(discover_claude_transcripts(&claude_dir));
    }
    if !has_override || cursor_override.is_some() {
        candidates.extend(discover_cursor_transcripts(
            state,
            &cursor_dir,
            &cursor_user_dir,
            ssh_probe_enabled,
            ssh_bin,
            ssh_timeout_ms,
            ssh_negative_ttl_ms,
        ));
    }

    let actor = actor_from_headers(headers, "local_transcript_sync");
    let mut ingested_sessions = 0usize;
    let mut new_turns_total = 0usize;
    let mut skipped = 0usize;
    let mut deferred_remote_sessions = 0usize;
    let mut errors = Vec::new();

    for cand in &candidates {
        if cand.blocked_remote_ssh {
            skipped += 1;
            deferred_remote_sessions += 1;
            continue;
        }
        let cid = &cand.session_id;
        // Strict space ownership guard: never ingest conversations owned by another space,
        // and never upload unprobed/unresolved Remote-SSH conversations into ANY space (including default).
        let owner = if cand.is_remote_ssh {
            if let Some(known) = state.registry.verified_route_space_for_session(cid) {
                known
            } else {
                let cwd_str = cand.embedded_cwd.as_deref().unwrap_or("");
                let resolved = kernel_core::space::resolve_space_for_cwd_and_remotes(
                    state.registry.global_home(),
                    &cfg,
                    FsPath::new(cwd_str),
                    &cand.embedded_remotes,
                )
                .space;
                state.registry.record_session_route(cid, &resolved, cwd_str);
                resolved
            }
        } else if let Some(known) = state.registry.owner_space_for_session(cid) {
            known
        } else if cand.embedded_cwd.is_some() || !cand.embedded_remotes.is_empty() {
            let cwd_path = FsPath::new(cand.embedded_cwd.as_deref().unwrap_or(""));
            kernel_core::space::resolve_space_for_cwd_and_remotes(
                state.registry.global_home(),
                &cfg,
                cwd_path,
                &cand.embedded_remotes,
            )
            .space
        } else {
            DEFAULT_SPACE_ID.to_string()
        };
        if owner != state.space {
            skipped += 1;
            continue;
        }

        let sess_meta = state.store.get_session(cid).ok().flatten();
        let cwd = sess_meta
            .as_ref()
            .map(|s| s.cwd.clone())
            .filter(|s| !s.is_empty())
            .or_else(|| state.registry.session_cwd(cid))
            .or_else(|| cand.embedded_cwd.clone())
            .unwrap_or_default();
        let repo_root = sess_meta
            .as_ref()
            .map(|s| s.repo_root.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| cwd.clone());
        let ws_id = sess_meta.and_then(|s| s.bound_workstream_id);

        match state.store.ingest_transcript_file(
            &cand.file_path,
            cand.host_hint,
            Some(cid),
            ws_id.as_deref(),
            &cwd,
            &repo_root,
            actor.clone(),
        ) {
            Ok(rep) => {
                if rep.skipped || rep.new_turns == 0 {
                    skipped += 1;
                } else {
                    if !cwd.is_empty() {
                        state
                            .registry
                            .record_session_route(cid, &state.space, &cwd);
                    }
                    ingested_sessions += 1;
                    new_turns_total += rep.new_turns;
                    state.emit("transcript_ingested", &rep.session_id, ws_id, None);
                }
            }
            Err(e) => errors.push(format!("{}: {}", cid, e)),
        }
    }

    json!({
        "ok": errors.is_empty(),
        "brain_dir": brain_dir.to_string_lossy(),
        "codex_sessions_dir": codex_dir.to_string_lossy(),
        "claude_projects_dir": claude_dir.to_string_lossy(),
        "cursor_projects_dir": cursor_dir.to_string_lossy(),
        "scanned": candidates.len(),
        "ingested_sessions": ingested_sessions,
        "new_turns": new_turns_total,
        "skipped": skipped,
        "deferred_remote_sessions": deferred_remote_sessions,
        "errors": errors,
    })
}
