//! Workstream action context derivation, status helpers, and explicit session binding.

use super::dto::{WorkstreamActionContext, WorkstreamBindResult, WorkstreamManageBody};
use super::linked_assets::pending_correction_summaries_scoped;
use crate::common::{
    resolve_effective_session_id, workstream_matches_cwd, CallerScopeCap, ControlPlaneError,
    RequestFacts, ScopePreset,
};
use kernel_core::models::Workstream;
use kernel_store::Store;

pub fn resolve_workstream_action_ctx_from_cap(
    store: &Store,
    facts: &RequestFacts,
    cap: CallerScopeCap,
) -> Result<WorkstreamActionContext, ControlPlaneError> {
    let source = cap.source();
    let active_scope = cap.active_scope().to_string();
    let ambient_cap = cap.ambient_read_cap(store, true)?;
    let read_cap = cap.effective_authority_cap(store)?;
    let scope_filter = read_cap.filter().clone();
    let effective_cwd = cap.effective_cwd().map(ToString::to_string);
    let (sid, explicit_sid) = resolve_effective_session_id(
        store,
        facts.header_session_id.as_deref(),
        effective_cwd.as_deref(),
        &active_scope,
    );
    let sess = store
        .get_session(&sid)
        .map_err(|e| ControlPlaneError::Internal(format!("lookup session '{sid}': {e}")))?;
    Ok(WorkstreamActionContext {
        source,
        active_scope,
        ambient_cap,
        read_cap,
        scope_filter,
        effective_cwd,
        sid,
        explicit_sid,
        sess,
    })
}

pub fn resolve_workstream_action_ctx(
    store: &Store,
    facts: &RequestFacts,
    req: &WorkstreamManageBody,
) -> Result<WorkstreamActionContext, ControlPlaneError> {
    let cap = CallerScopeCap::derive(
        store,
        facts,
        ScopePreset::WorkstreamAction {
            body_cwd: req.cwd.as_deref(),
        },
        req.scope.as_deref(),
    )?;
    resolve_workstream_action_ctx_from_cap(store, facts, cap)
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
        .filter(|w| ctx.read_cap.matches(&w.scope_id))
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
            .workstream_timeline_stats(&w.id)
            .map(|s| s.event_count)
            .unwrap_or(0);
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
    let Some(ws) = store
        .get_workstream_by_id_or_slug(slug)
        .map_err(|e| ControlPlaneError::Internal(e.to_string()))?
    else {
        return Err(ControlPlaneError::NotFound(format!(
            "workstream not found: {}",
            slug
        )));
    };
    ctx.read_cap
        .ensure_entity_in_scope(store, "workstream", &ws.slug, &ws.scope_id)?;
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
    let pending_corrections =
        pending_correction_summaries_scoped(store, &ws, &ctx.scope_filter);
    Ok(WorkstreamBindResult {
        session_id: ctx.sid.clone(),
        workstream: ws,
        pending_corrections,
        refs,
        refs_total,
    })
}
