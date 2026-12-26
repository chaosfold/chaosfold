//! Todo create/update/delete application use cases with dual-entity CAS (`Step A2`).

use super::dto::{TodoDeleteResult, TodoManageBody, TodoWriteResult};
use crate::common::{
    commit_with_implicit_cas, guard_opt_mut, guard_opt_vec_mut, resolve_optional_workstream_id,
    ControlPlaneError, RequestFacts,
};
use crate::workstream::ops::build_reopen_closed_workstream_op;
use crate::workstream::swimlane::{build_todo_transition_op, TodoTransitionSpec};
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
        .filter(|s| !s.is_empty() && *s != "all" && *s != "default")
        .map(ToString::to_string)
        .or_else(|| ws_binding_changed.then(|| linked_ws.map(|w| w.scope_id.clone())).flatten())
        .or_else(|| existing.map(|w| w.scope_id.clone()))
        .or_else(|| linked_ws.map(|w| w.scope_id.clone()))
        .unwrap_or_else(|| active_scope.to_string())
}

type TodoUpsertOpsResult = (Vec<(String, OpPayload)>, Option<(String, String)>);

struct TodoSideEffectInput<'a> {
    target_scope: String,
    existing: Option<&'a Todo>,
    id: &'a str,
    title: &'a str,
    ws_id: Option<&'a str>,
    final_status: &'a str,
    linked_ws: Option<&'a Workstream>,
    now_ts: String,
}

fn append_todo_transition_and_reopen(
    scoped_ops: &mut Vec<(String, OpPayload)>,
    input: TodoSideEffectInput<'_>,
) -> Option<(String, String)> {
    if let (Some(prev), Some(wid)) = (input.existing, input.ws_id) {
        if let Some(tx_op) = build_todo_transition_op(TodoTransitionSpec {
            todo_id: input.id,
            ws_id: wid,
            title: input.title,
            prev_status: &prev.status,
            next_status: input.final_status,
            now_ts: &input.now_ts,
        }) {
            scoped_ops.push((input.target_scope, tx_op));
        }
    }
    let is_live_todo = input.final_status != "done" && input.final_status != "cancelled";
    if let Some((scope, ws_op, rw_id, rw_rev)) =
        build_reopen_closed_workstream_op(is_live_todo, input.linked_ws, input.now_ts)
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
    let final_status = req
        .status
        .or_else(|| existing.map(|t| t.status.clone()))
        .unwrap_or_else(|| "inbox".into());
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
    let transition_title = title.clone();
    let transition_ws_id = ws_id.clone();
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
        blocker_reason: req
            .blocker_reason
            .or_else(|| existing.map(|t| t.blocker_reason.clone()))
            .unwrap_or_default(),
        tags: req
            .tags
            .or_else(|| existing.map(|t| t.tags.clone()))
            .unwrap_or_default(),
        attachments,
        timestamp: now_ts.clone(),
    };
    let mut scoped_ops = vec![(target_scope.clone(), op)];
    let reopened_ws = append_todo_transition_and_reopen(
        &mut scoped_ops,
        TodoSideEffectInput {
            target_scope,
            existing,
            id,
            title: &transition_title,
            ws_id: transition_ws_id.as_deref(),
            final_status: &final_status,
            linked_ws,
            now_ts,
        },
    );
    (scoped_ops, reopened_ws)
}

fn build_todo_rev_checks(
    id: &str,
    existing: Option<&Todo>,
    explicit_rev: Option<&str>,
    linked_ws: Option<&Workstream>,
    reopened_ws: Option<(String, String)>,
) -> (Vec<RevisionCheck>, Option<String>) {
    let mut rev_checks = Vec::new();
    if let Some(expected_revision) = explicit_rev
        .map(str::to_string)
        .or_else(|| existing.map(|t| t.revision.clone()))
    {
        rev_checks.push(RevisionCheck {
            target: RevisionTarget::Todo(id.to_string()),
            expected_revision,
        });
    }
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

fn try_commit_todo_upsert_once(
    store: &Store,
    facts: &RequestFacts,
    mut req: TodoManageBody,
    sess_ws: Option<String>,
    active_scope: &str,
    explicit_rev: Option<&str>,
) -> anyhow::Result<Result<TodoWriteResult, ControlPlaneError>> {
    let existing = match resolve_existing_todo_for_upsert(store, &req)? {
        Ok(v) => v,
        Err(err) => return Ok(Err(err)),
    };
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
    let (scoped_ops, reopened_ws) = build_todo_upsert_ops(
        req,
        existing.as_ref(),
        &id,
        title,
        ws_id.clone(),
        linked_ws.as_ref(),
        active_scope,
    );
    let (rev_checks, reopened_workstream_id) = build_todo_rev_checks(
        &id,
        existing.as_ref(),
        explicit_rev,
        linked_ws.as_ref(),
        reopened_ws,
    );
    let outcome = store.commit_scoped_ops_checked_many_with_outcome(
        facts.actor.clone(),
        scoped_ops,
        &rev_checks,
    )?;
    let todo = outcome.todos.get(&id).cloned();
    let committed_attachments = todo
        .as_ref()
        .map(|t| t.attachments.clone())
        .unwrap_or_default();
    Ok(Ok(TodoWriteResult {
        id,
        workstream_id: ws_id,
        reopened_workstream_id,
        todo,
        committed_attachments,
    }))
}

pub fn upsert_todo(
    store: &Store,
    _permit: WorkstreamWritePermit<'_>,
    facts: &RequestFacts,
    mut req: TodoManageBody,
    sess_ws: Option<String>,
    active_scope: &str,
) -> Result<TodoWriteResult, ControlPlaneError> {
    guard_todo_upsert_req(store, &mut req)?;
    let explicit_rev = facts
        .if_match_revision
        .clone()
        .or_else(|| req.expected_revision.clone());
    match commit_with_implicit_cas(explicit_rev.as_deref(), |exp| {
        try_commit_todo_upsert_once(store, facts, req.clone(), sess_ws.clone(), active_scope, exp)
    }) {
        Ok(Ok(done)) => Ok(done),
        Ok(Err(err)) => Err(err),
        Err(e) => {
            let current = req
                .id
                .as_deref()
                .and_then(|id| store.get_todo(id).ok().flatten());
            Err(ControlPlaneError::from_revision_or_internal(e, json!(current)))
        }
    }
}

pub fn delete_todo(
    store: &Store,
    _permit: WorkstreamWritePermit<'_>,
    facts: &RequestFacts,
    req: TodoManageBody,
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
        .if_match_revision
        .clone()
        .or_else(|| req.expected_revision.clone());
    match commit_with_implicit_cas(explicit_rev.as_deref(), |exp| {
        let Some(cur) = store.get_todo(&id)? else {
            return Ok(Err(ControlPlaneError::NotFound(format!(
                "todo not found: {}",
                id
            ))));
        };
        let chk = RevisionCheck {
            target: RevisionTarget::Todo(cur.id.clone()),
            expected_revision: exp.map(str::to_string).unwrap_or_else(|| cur.revision.clone()),
        };
        let op = OpPayload::TodoDelete {
            id: cur.id.clone(),
            timestamp: now_utc_rfc3339(),
        };
        store.commit_ops_checked(
            facts.actor.clone(),
            Some(&cur.scope_id),
            vec![op],
            Some(&chk),
        )?;
        Ok(Ok(TodoDeleteResult {
            id: cur.id,
            workstream_id: cur.workstream_id,
        }))
    }) {
        Ok(Ok(res)) => Ok(res),
        Ok(Err(err)) => Err(err),
        Err(e) => Err(ControlPlaneError::from_revision_or_internal(
            e,
            json!(store.get_todo(&id).ok().flatten()),
        )),
    }
}
