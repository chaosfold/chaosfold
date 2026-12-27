//! Workstream action context derivation, status helpers, and explicit session binding.

use super::dto::{WorkstreamActionContext, WorkstreamBindResult, WorkstreamManageBody};
use super::linked_assets::pending_correction_summaries;
use crate::common::{
    canonicalize_existing_cwd, resolve_effective_session_id, resolve_read_scope,
    workstream_matches_cwd, ControlPlaneError, RequestFacts,
};
use kernel_core::models::Workstream;
use kernel_core::scope::{build_scope_filter, resolve_project_scope, ScopeFilter};
use kernel_store::Store;

pub fn resolve_workstream_action_ctx(
    store: &Store,
    facts: &RequestFacts,
    req: &WorkstreamManageBody,
) -> WorkstreamActionContext {
    let (mut active_scope, mut scope_filter) =
        resolve_read_scope(store, facts, req.scope.as_deref(), false);
    let effective_cwd = req
        .cwd
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(canonicalize_existing_cwd)
        .or_else(|| facts.header_cwd.clone());
    if let Some(cwd_str) = effective_cwd.as_deref() {
        let raw_scope = resolve_project_scope(std::path::Path::new(cwd_str), None).scope_id;
        active_scope = store.resolve_canonical_scope(&raw_scope);
        scope_filter = store.resolve_scope_filter(build_scope_filter(
            &active_scope,
            store.live_config().scope_mode,
            req.scope.as_deref(),
        ));
    }
    let (sid, explicit_sid) = resolve_effective_session_id(
        store,
        facts.header_session_id.as_deref(),
        effective_cwd.as_deref(),
        &active_scope,
    );
    let sess = store.get_session(&sid).ok().flatten();
    WorkstreamActionContext {
        active_scope,
        scope_filter,
        effective_cwd,
        sid,
        explicit_sid,
        sess,
    }
}

pub fn resolve_bound_and_cwd_hint(
    store: &Store,
    ctx: &WorkstreamActionContext,
) -> (Option<Workstream>, Option<Workstream>) {
    let bound = ctx
        .sess
        .as_ref()
        .and_then(|s| s.bound_workstream_id.as_deref())
        .and_then(|id| store.get_workstream_by_id_or_slug(id).ok().flatten())
        .filter(|w| ctx.explicit_sid || workstream_matches_cwd(w, ctx.effective_cwd.as_deref()));
    let cwd_for_hint = ctx.effective_cwd.clone().or_else(|| {
        ctx.sess.as_ref().map(|s| {
            if !s.repo_root.is_empty() {
                s.repo_root.clone()
            } else {
                s.cwd.clone()
            }
        })
    });
    let cwd_hint = if bound.is_none() || ctx.effective_cwd.is_some() {
        cwd_for_hint.as_deref().and_then(|d| {
            store
                .get_cwd_hint_workstream(d)
                .ok()
                .flatten()
                .filter(|w| ctx.scope_filter.matches(&w.scope_id))
        })
    } else {
        None
    };
    (bound, cwd_hint)
}

pub fn compute_status_drift_warnings(
    store: &Store,
    bound: Option<&Workstream>,
    active_scope: &str,
) -> Vec<String> {
    let mut drift_warnings = Vec::new();
    if let (Some(w), true) = (bound, active_scope != "personal") {
        let mut proj_mems = 0i64;
        for s in store.list_scopes().unwrap_or_default() {
            if s.scope_id == active_scope {
                proj_mems = s.memory_count;
            }
        }
        let ws_tl = store
            .list_timeline(Some(&w.id), 30, &ScopeFilter::All)
            .unwrap_or_default()
            .into_iter()
            .filter(|e| e.kind != super::swimlane::STAGE_TRANSITION_KIND)
            .count();
        if proj_mems == 0 && ws_tl >= 3 {
            drift_warnings.push(format!(
                "No project-scoped Memory Graph nodes exist for '{}' despite {}+ logged milestones; distill durable project/architecture knowledge via `chaosfold memory upsert <key> --parent <router_key>`.",
                active_scope, ws_tl
            ));
        }
    }
    drift_warnings
}

pub fn resolve_status_hint(bound: Option<&Workstream>, cwd_hint: Option<&Workstream>) -> String {
    if bound.is_some() {
        "Session is bound to the active workstream above. Run `chaosfold ws get-ref <ref_id>` to read any specific reference document.".to_string()
    } else if let Some(h) = cwd_hint {
        format!(
            "Session unbound. Recent workstream for this directory is '{}' ({}). Run `chaosfold ws bind {}` if continuing, or create a new workstream.",
            h.slug, h.title, h.slug
        )
    } else {
        "Session unbound. Run `chaosfold ws list` or create a new task-specific workstream with `chaosfold ws create`.".to_string()
    }
}

pub fn bind_workstream_session(
    store: &Store,
    ctx: &WorkstreamActionContext,
    slug: Option<&str>,
) -> Result<WorkstreamBindResult, ControlPlaneError> {
    let Some(slug) = slug.filter(|s| !s.is_empty()) else {
        return Err(ControlPlaneError::BadRequest(
            "slug is required for bind".into(),
        ));
    };
    let Some(ws) = store.get_workstream_by_id_or_slug(slug).ok().flatten() else {
        return Err(ControlPlaneError::NotFound(format!(
            "workstream not found: {}",
            slug
        )));
    };
    let dir = ctx.effective_cwd.as_deref().or_else(|| {
        ctx.sess.as_ref().map(|s| {
            if !s.repo_root.is_empty() {
                s.repo_root.as_str()
            } else {
                s.cwd.as_str()
            }
        })
    });
    store
        .bind_session_workstream(&ctx.sid, &ws.id, dir)
        .map_err(|e| ControlPlaneError::Internal(e.to_string()))?;
    let (refs, refs_total) = store
        .search_workstream_refs(&ws.id, None, 25, 0)
        .unwrap_or_default();
    let pending_corrections = pending_correction_summaries(store, &ws);
    Ok(WorkstreamBindResult {
        session_id: ctx.sid.clone(),
        workstream: ws,
        pending_corrections,
        refs,
        refs_total,
    })
}
