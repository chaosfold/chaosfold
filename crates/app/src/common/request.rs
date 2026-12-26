//! Explicit HTTP-free caller request facts and pure scope/session/path helpers (`Step A1`).
//!
//! Keeps raw caller-provided facts separate from domain-specific context derivation so each
//! domain (`workstream`, `todo`, `dataset`) preserves its exact precedence rules.

use super::error::ControlPlaneError;
use kernel_core::branding::DEFAULT_SCOPE_ID;
use kernel_core::models::Workstream;
use kernel_core::ops::ActorRef;
use kernel_core::scope::{build_scope_filter, ScopeFilter};
use kernel_store::Store;

#[derive(Debug, Clone, Default)]
pub struct RequestFacts {
    pub actor: ActorRef,
    pub header_scope: Option<String>,
    pub header_cwd: Option<String>,
    pub header_session_id: Option<String>,
    pub if_match_revision: Option<String>,
}

pub fn canonicalize_existing_cwd(raw: &str) -> String {
    let trimmed = raw.trim();
    std::fs::canonicalize(trimmed)
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|_| trimmed.to_string())
}

pub fn validate_safe_path_segment(label: &str, raw: &str) -> Result<(), ControlPlaneError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed == "."
        || trimmed == ".."
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains('\0')
    {
        return Err(ControlPlaneError::BadRequest(format!(
            "invalid {} '{}': must be a non-empty single path segment without '/', '\\\\', '..', or NUL",
            label, raw
        )));
    }
    Ok(())
}

pub fn count_numeric_markdown_table_rows(md: &str) -> usize {
    md.lines()
        .map(str::trim)
        .filter(|l| l.starts_with('|') && l.matches('|').count() >= 3)
        .filter(|l| !l.chars().all(|c| matches!(c, '|' | '-' | ':' | ' ')))
        .filter(|l| l.chars().any(|c| c.is_ascii_digit()))
        .count()
}

pub fn resolve_read_scope(
    store: &Store,
    facts: &RequestFacts,
    requested: Option<&str>,
    default_all_when_unscoped: bool,
) -> (String, ScopeFilter) {
    let header_or_session_scope = facts
        .header_scope
        .clone()
        .or_else(|| {
            facts
                .header_session_id
                .as_deref()
                .and_then(|sid| store.get_session(sid).ok().flatten())
                .map(|s| s.scope_id)
                .filter(|s| !s.trim().is_empty())
        })
        .map(|s| store.resolve_canonical_scope(&s));
    let active = header_or_session_scope
        .clone()
        .unwrap_or_else(|| DEFAULT_SCOPE_ID.to_string());
    let req_clean = requested.map(str::trim).filter(|s| !s.is_empty());
    if req_clean.is_none() && header_or_session_scope.is_none() && default_all_when_unscoped {
        return (active, ScopeFilter::All);
    }
    let filter = store.resolve_scope_filter(build_scope_filter(
        &active,
        store.live_config().scope_mode,
        req_clean,
    ));
    (active, filter)
}

pub fn resolve_effective_session_id(
    store: &Store,
    header_sid: Option<&str>,
    effective_cwd: Option<&str>,
    active_scope: &str,
) -> (String, bool) {
    if let Some(sid) = header_sid.map(str::trim).filter(|s| !s.is_empty()) {
        return (sid.to_string(), true);
    }
    if let Some(cwd) = effective_cwd.map(str::trim).filter(|s| !s.is_empty()) {
        if let Ok(Some(sess)) = store.find_latest_active_session_for_cwd(cwd) {
            return (sess.session_id, false);
        }
    }
    let scope = active_scope.trim();
    let suffix = if scope.is_empty() {
        DEFAULT_SCOPE_ID
    } else {
        scope
    };
    (format!("default:{}", suffix), false)
}

pub fn workstream_matches_cwd(ws: &Workstream, cwd: Option<&str>) -> bool {
    let Some(dir) = cwd.map(str::trim).filter(|s| !s.is_empty()) else {
        return true;
    };
    if ws.repo_refs.is_empty() {
        return true;
    }
    let norm_dir = dir.trim_end_matches('/');
    ws.repo_refs.iter().any(|r| {
        let nr = r.trim().trim_end_matches('/');
        !nr.is_empty()
            && (norm_dir == nr
                || norm_dir.starts_with(&format!("{}/", nr))
                || nr.starts_with(&format!("{}/", norm_dir)))
    })
}

pub fn session_bound_workstream_id(
    store: &Store,
    sid: &str,
    explicit_sid: bool,
    cwd: Option<&str>,
) -> Option<String> {
    store
        .get_session(sid)
        .ok()
        .flatten()
        .and_then(|s| s.bound_workstream_id)
        .and_then(|id| store.get_workstream_by_id_or_slug(&id).ok().flatten())
        .filter(|w| explicit_sid || workstream_matches_cwd(w, cwd))
        .map(|w| w.id)
}

pub fn resolve_optional_workstream_id(
    store: &Store,
    raw: Option<&str>,
) -> Result<Option<String>, ControlPlaneError> {
    let Some(key) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    match store.get_workstream_by_id_or_slug(key) {
        Ok(Some(ws)) => Ok(Some(ws.id)),
        Ok(None) => Err(ControlPlaneError::NotFound(format!(
            "workstream not found: {}",
            key
        ))),
        Err(e) => Err(ControlPlaneError::Internal(e.to_string())),
    }
}
