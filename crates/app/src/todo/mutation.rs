//! Todo create/update/delete application use cases with dual-entity CAS (`Step A2`).

use super::dto::{TodoDeleteResult, TodoManageBody, TodoWriteResult};
use crate::common::{
    commit_with_implicit_cas, guard_opt_mut, guard_opt_vec_mut, resolve_optional_workstream_id,
    resolve_todo_blocker_reason, CallerReadCap, CallerScopeCap, ControlPlaneError, RequestFacts,
    ScopePreset,
};
use crate::workstream::ops::build_reopen_closed_workstream_op;
use crate::workstream::WorkstreamWritePermit;
use kernel_core::models::{new_ulid, now_utc_rfc3339, Todo, Workstream};
use kernel_core::ops::OpPayload;
use kernel_store::{RevisionCheck, RevisionTarget, Store};
use serde_json::json;

fn guard_todo_upsert_req(store: &Store, req: &mut TodoManageBody) -> Result<(), ControlPlaneError> {
    guard_opt_mut(store, &mut req.title)?;
    guard_opt_mut(store, &mut req.description)?;
    guard_opt_mut(store, &mut req.blocker_reason)?;
    guard_opt_vec_mut(store, &mut req.tags)?;
    Ok(())
}

fn resolve_todo_target_scope(
    req_scope: Option<&str>,
    ws_binding_changed: bool,
    existing: Option<&Todo>,
    linked_ws: Option<&Workstream>,
    active_scope: &str,
) -> String {
    req_scope
        .map(str::trim)
        .filter(|s| !s.is_empty() && !kernel_core::scope::is_scope_filter_keyword(s))
        .map(ToString::to_string)
        .or_else(|| ws_binding_changed.then(|| linked_ws.map(|w| w.scope_id.clone())).flatten())
        .or_else(|| existing.map(|w| w.scope_id.clone()))
        .or_else(|| linked_ws.map(|w| w.scope_id.clone()))
        .unwrap_or_else(|| active_scope.to_string())
}

type TodoUpsertOpsResult = (Vec<(String, OpPayload)>, Option<(String, String)>);

fn append_todo_reopen_if_needed(
    scoped_ops: &mut Vec<(String, OpPayload)>,
    final_status: &str,
    linked_ws: Option<&Workstream>,
    now_ts: String,
) -> Option<(String, String)> {
    let is_live_todo = final_status != "done" && final_status != "cancelled";
    if let Some((scope, ws_op, rw_id, rw_rev)) =
        build_reopen_closed_workstream_op(is_live_todo, linked_ws, now_ts)
    {
        scoped_ops.push((scope, ws_op));
        return Some((rw_id, rw_rev));
    }
    None
}

fn build_todo_upsert_ops(
    req: TodoManageBody,
    existing: Option<&Todo>,
    id: &str,
    title: String,
    ws_id: Option<String>,
    linked_ws: Option<&Workstream>,
    active_scope: &str,
) -> TodoUpsertOpsResult {
    let attachments = req
        .attachments
        .unwrap_or_else(|| existing.map(|t| t.attachments.clone()).unwrap_or_default());
    let raw_status = req
        .status
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| existing.map(|t| t.status.trim()).filter(|s| !s.is_empty()))
        .unwrap_or("inbox");
    let final_status = if raw_status.eq_ignore_ascii_case("blocked") {
        "blocked".to_string()
    } else {
        raw_status.to_string()
    };
    let ws_binding_changed =
        existing.is_none() || existing.and_then(|t| t.workstream_id.as_deref()) != ws_id.as_deref();
    let target_scope = resolve_todo_target_scope(
        req.scope.as_deref(),
        ws_binding_changed,
        existing,
        linked_ws,
        active_scope,
    );
    let now_ts = now_utc_rfc3339();
    let op = OpPayload::TodoUpsert {
        id: id.to_string(),
        workstream_id: ws_id,
        title,
        description: req
            .description
            .or_else(|| existing.map(|t| t.description.clone()))
            .unwrap_or_default(),
        status: final_status.clone(),
        priority: req
            .priority
            .or_else(|| existing.map(|t| t.priority))
            .unwrap_or(2),
        due_at: req
            .due_at
            .or_else(|| existing.and_then(|t| t.due_at.clone())),
        source: req
            .source
            .or_else(|| existing.map(|t| t.source.clone()))
            .unwrap_or_else(|| "agent_extracted".into()),
        blocker_reason: resolve_todo_blocker_reason(existing, &final_status, req.blocker_reason),
        tags: req
            .tags
            .or_else(|| existing.map(|t| t.tags.clone()))
            .unwrap_or_default(),
        attachments,
        timestamp: now_ts.clone(),
    };
    let mut scoped_ops = vec![(target_scope, op)];
    let reopened_ws = append_todo_reopen_if_needed(&mut scoped_ops, &final_status, linked_ws, now_ts);
    (scoped_ops, reopened_ws)
}

fn build_todo_rev_checks(
    id: &str,
    existing: Option<&Todo>,
    explicit_rev: Option<&str>,
    linked_ws: Option<&Workstream>,
    reopened_ws: Option<(String, String)>,
) -> (Vec<RevisionCheck>, Option<String>) {
    let expected_revision = explicit_rev
        .map(str::to_string)
        .or_else(|| existing.map(|t| t.revision.clone()))
        .unwrap_or_default();
    let mut rev_checks = vec![RevisionCheck {
        target: RevisionTarget::Todo(id.to_string()),
        expected_revision,
    }];
    let reopened_workstream_id = reopened_ws.map(|(rw_id, rw_rev)| {
        rev_checks.push(RevisionCheck {
            target: RevisionTarget::Workstream(rw_id.clone()),
            expected_revision: rw_rev,
        });
        rw_id
    });
    if let Some(ws) = linked_ws {
        if reopened_workstream_id.as_deref() != Some(ws.id.as_str()) {
            rev_checks.push(RevisionCheck {
                target: RevisionTarget::Workstream(ws.id.clone()),
                expected_revision: ws.revision.clone(),
            });
        }
    }
    (rev_checks, reopened_workstream_id)
}

fn resolve_existing_todo_for_upsert(
    store: &Store,
    req: &TodoManageBody,
) -> anyhow::Result<Result<Option<Todo>, ControlPlaneError>> {
    let req_id = req.id.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let is_strict_update = req.action == "update";
    if is_strict_update && req_id.is_none() {
        return Ok(Err(ControlPlaneError::BadRequest(
            "id is required for todo update".into(),
        )));
    }
    let existing = match req_id {
        Some(id) => store.get_todo(id)?,
        None => None,
    };
    if is_strict_update && existing.is_none() {
        return Ok(Err(ControlPlaneError::NotFound(format!(
            "todo not found: {}",
            req_id.unwrap_or_default()
        ))));
    }
    Ok(Ok(existing))
}

fn authorize_todo_upsert_scope(
    store: &Store,
    auth_cap: &CallerReadCap,
    existing: Option<&Todo>,
    linked_ws: Option<&Workstream>,
    target_scope: &str,
) -> Result<(), ControlPlaneError> {
    if let Some(ex) = existing {
        auth_cap.ensure_entity_in_scope(store, "todo", &ex.id, &ex.scope_id)?;
    }
    if let Some(ws) = linked_ws {
        auth_cap.ensure_entity_in_scope(store, "workstream", &ws.slug, &ws.scope_id)?;
    }
    let todo_label = existing.map(|t| t.id.as_str()).unwrap_or("todo");
    auth_cap.ensure_entity_in_scope(store, "todo", todo_label, target_scope)?;
    Ok(())
}

struct ResolvedTodoUpsertTargets {
    existing: Option<Todo>,
    id: String,
    title: String,
    ws_id: Option<String>,
    linked_ws: Option<Workstream>,
}

fn prepare_todo_upsert_targets(
    store: &Store,
    auth_cap: &CallerReadCap,
    req: &mut TodoManageBody,
    sess_ws: Option<String>,
) -> anyhow::Result<Result<ResolvedTodoUpsertTargets, ControlPlaneError>> {
    let existing = match resolve_existing_todo_for_upsert(store, req)? {
        Ok(v) => v,
        Err(err) => return Ok(Err(err)),
    };
    if let Some(ref ex) = existing {
        if let Err(err) = auth_cap.ensure_entity_in_scope(store, "todo", &ex.id, &ex.scope_id) {
            return Ok(Err(err));
        }
    }
    let explicit_ws = match resolve_optional_workstream_id(store, req.workstream_id.as_deref()) {
        Ok(v) => v,
        Err(err) => return Ok(Err(err)),
    };
    let id = existing
        .as_ref()
        .map(|t| t.id.clone())
        .unwrap_or_else(|| format!("tod_{}", new_ulid()));
    let title = match req
        .title
        .take()
        .or_else(|| existing.as_ref().map(|t| t.title.clone()))
    {
        Some(t) if !t.trim().is_empty() => t,
        _ => return Ok(Err(ControlPlaneError::BadRequest("title is required".into()))),
    };
    let ws_id = if req.clear_workstream {
        None
    } else if existing.is_some() {
        explicit_ws.or_else(|| existing.as_ref().and_then(|t| t.workstream_id.clone()))
    } else {
        explicit_ws.or(sess_ws)
    };
    let linked_ws = match ws_id.as_deref() {
        Some(wid) => store.get_workstream_by_id_or_slug(wid)?,
        None => None,
    };
    Ok(Ok(ResolvedTodoUpsertTargets {
        existing,
        id,
        title,
        ws_id,
        linked_ws,
    }))
}

fn try_commit_todo_upsert_once(
    store: &Store,
    facts: &RequestFacts,
    mut req: TodoManageBody,
    sess_ws: Option<String>,
    active_scope: &str,
    auth_cap: &CallerReadCap,
    explicit_rev: Option<&str>,
) -> anyhow::Result<Result<TodoWriteResult, ControlPlaneError>> {
    let targets = match prepare_todo_upsert_targets(store, auth_cap, &mut req, sess_ws)? {
        Ok(v) => v,
        Err(err) => return Ok(Err(err)),
    };
    let (scoped_ops, reopened_ws) = build_todo_upsert_ops(
        req,
        targets.existing.as_ref(),
        &targets.id,
        targets.title,
        targets.ws_id.clone(),
        targets.linked_ws.as_ref(),
        active_scope,
    );
    let target_scope = scoped_ops.first().map(|(s, _)| s.as_str()).unwrap_or(active_scope);
    if let Err(err) = authorize_todo_upsert_scope(
        store,
        auth_cap,
        targets.existing.as_ref(),
        targets.linked_ws.as_ref(),
        target_scope,
    ) {
        return Ok(Err(err));
    }
    let (rev_checks, reopened_workstream_id) = build_todo_rev_checks(
        &targets.id,
        targets.existing.as_ref(),
        explicit_rev,
        targets.linked_ws.as_ref(),
        reopened_ws,
    );
    let outcome = store.commit_scoped_ops_checked_many_with_outcome(
        facts.actor.clone(),
        scoped_ops,
        &rev_checks,
    )?;
    let todo = outcome.todos.get(&targets.id).cloned();
    let committed_attachments = todo
        .as_ref()
        .map(|t| t.attachments.clone())
        .unwrap_or_default();
    Ok(Ok(TodoWriteResult {
        id: targets.id,
        workstream_id: targets.ws_id,
        reopened_workstream_id,
        todo,
        committed_attachments,
    }))
}

pub fn upsert_todo_with_cap(
    store: &Store,
    _permit: WorkstreamWritePermit<'_>,
    facts: &RequestFacts,
    mut req: TodoManageBody,
    sess_ws: Option<String>,
    active_scope: &str,
    auth_cap: &CallerReadCap,
) -> Result<TodoWriteResult, ControlPlaneError> {
    guard_todo_upsert_req(store, &mut req)?;
    let explicit_rev = facts
        .resolve_precondition(req.expected_revision.as_deref())?
        .to_optional_revision();
    match commit_with_implicit_cas(explicit_rev.as_deref(), |exp| {
        try_commit_todo_upsert_once(
            store,
            facts,
            req.clone(),
            sess_ws.clone(),
            active_scope,
            auth_cap,
            exp,
        )
    }) {
        Ok(Ok(done)) => Ok(done),
        Ok(Err(err)) => Err(err),
        Err(e) => {
            let current = req
                .id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .and_then(|id| store.get_todo(id).ok().flatten())
                .filter(|t| auth_cap.matches(&store.resolve_canonical_scope(&t.scope_id)));
            Err(ControlPlaneError::from_revision_or_internal(e, json!(current)))
        }
    }
}

pub fn upsert_todo(
    store: &Store,
    permit: WorkstreamWritePermit<'_>,
    facts: &RequestFacts,
    req: TodoManageBody,
    sess_ws: Option<String>,
    active_scope: &str,
) -> Result<TodoWriteResult, ControlPlaneError> {
    let cap = CallerScopeCap::derive(store, facts, ScopePreset::ScopedAction, req.scope.as_deref())?;
    let auth_cap = cap.ambient_read_cap(store, true)?;
    upsert_todo_with_cap(store, permit, facts, req, sess_ws, active_scope, &auth_cap)
}

pub fn delete_todo_with_cap(
    store: &Store,
    _permit: WorkstreamWritePermit<'_>,
    facts: &RequestFacts,
    req: TodoManageBody,
    auth_cap: &CallerReadCap,
) -> Result<TodoDeleteResult, ControlPlaneError> {
    let Some(id) = req
        .id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
    else {
        return Err(ControlPlaneError::BadRequest(
            "id is required for delete".into(),
        ));
    };
    let explicit_rev = facts
        .resolve_precondition(req.expected_revision.as_deref())?
        .to_optional_revision();
    match commit_with_implicit_cas(explicit_rev.as_deref(), |exp| {
        let Some(cur) = store.get_todo(&id)? else {
            return Ok(Err(ControlPlaneError::NotFound(format!(
                "todo not found: {}",
                id
            ))));
        };
        if let Err(err) = auth_cap.ensure_entity_in_scope(store, "todo", &cur.id, &cur.scope_id) {
            return Ok(Err(err));
        }
        let chk = RevisionCheck {
            target: RevisionTarget::Todo(cur.id.clone()),
            expected_revision: exp.map(str::to_string).unwrap_or_else(|| cur.revision.clone()),
        };
        let op = OpPayload::TodoDelete {
            id: cur.id.clone(),
            timestamp: now_utc_rfc3339(),
        };
        let outcome = store.commit_ops_checked_with_outcome(
            facts.actor.clone(),
            Some(&cur.scope_id),
            vec![op],
            &chk,
        )?;
        let deleted = outcome.todo_deletes.iter().any(|d| d.deleted);
        if !deleted {
            return Ok(Err(ControlPlaneError::ConflictMessage(format!(
                "todo delete for '{}' was superseded by a newer revision",
                cur.id
            ))));
        }
        Ok(Ok(TodoDeleteResult {
            id: cur.id,
            workstream_id: cur.workstream_id,
            deleted,
        }))
    }) {
        Ok(Ok(res)) => Ok(res),
        Ok(Err(err)) => Err(err),
        Err(e) => {
            let current = store
                .get_todo(&id)
                .ok()
                .flatten()
                .filter(|t| auth_cap.matches(&store.resolve_canonical_scope(&t.scope_id)));
            Err(ControlPlaneError::from_revision_or_internal(e, json!(current)))
        }
    }
}

pub fn delete_todo(
    store: &Store,
    permit: WorkstreamWritePermit<'_>,
    facts: &RequestFacts,
    req: TodoManageBody,
) -> Result<TodoDeleteResult, ControlPlaneError> {
    let cap = CallerScopeCap::derive(store, facts, ScopePreset::ScopedAction, req.scope.as_deref())?;
    let auth_cap = cap.effective_authority_cap(store)?;
    delete_todo_with_cap(store, permit, facts, req, &auth_cap)
}
