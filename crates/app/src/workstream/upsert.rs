//! Workstream create/update/pin/unpin application use case (`Step A2`).

use super::dag::{
    check_parent_all_children_done, count_unfinished_children, find_newly_unblocked_dependents,
};
use super::dto::{
    ChangedTodo, WorkstreamActionContext, WorkstreamManageBody, WorkstreamWritePermit,
    WorkstreamWriteResult,
};
use super::ops::{
    append_parent_todo_sync_op, append_ws_todo_cascade_ops, build_ws_upsert_op,
    resolve_ws_cautions, resolve_ws_dag_and_provenance, resolve_ws_pin_and_status,
    ResolvedWsDag, ResolvedWsStatus, TodoCascadeCounts, WsOpsOut, WsUpsertOpMeta,
};
use crate::common::{
    commit_with_implicit_cas, guard_json_value, guard_opt_mut, guard_opt_vec_mut, guard_vec_mut,
    validate_safe_path_segment, ControlPlaneError, RequestFacts,
};
use kernel_core::models::{new_ulid, now_utc_rfc3339, Workstream};
use kernel_core::ops::OpPayload;
use kernel_store::{RevisionCheck, RevisionTarget, Store};
use serde_json::json;

struct WsUpsertCommitInput {
    ws_id: String,
    structured_only: bool,
    pre_cap_count: usize,
    next_parent_id: Option<String>,
    ws_status: ResolvedWsStatus,
    scoped_ops: Vec<(String, OpPayload)>,
    rev_checks: Vec<RevisionCheck>,
    cascades: TodoCascadeCounts,
    synced_parent_todo: Option<String>,
}

struct WsScopedOpsBundle {
    scoped_ops: Vec<(String, OpPayload)>,
    rev_checks: Vec<RevisionCheck>,
    cascades: TodoCascadeCounts,
    synced_parent_todo: Option<String>,
    next_parent_id: Option<String>,
}

struct WsResolvedPrep {
    ws_id: String,
    slug: String,
    cautions: Vec<String>,
    dag: ResolvedWsDag,
    ws_status: ResolvedWsStatus,
}

fn guard_workstream_upsert_req(
    store: &Store,
    req: &mut WorkstreamManageBody,
) -> Result<(), ControlPlaneError> {
    guard_opt_mut(store, &mut req.title)?;
    guard_opt_mut(store, &mut req.goal)?;
    guard_opt_mut(store, &mut req.current_state)?;
    guard_vec_mut(store, &mut req.add_cautions)?;
    guard_opt_vec_mut(store, &mut req.cautions)?;
    guard_opt_vec_mut(store, &mut req.decisions)?;
    guard_opt_vec_mut(store, &mut req.blockers)?;
    guard_opt_vec_mut(store, &mut req.open_questions)?;
    guard_opt_vec_mut(store, &mut req.next_steps)?;
    if let Some(ref mut layout) = req.canvas_layout {
        guard_json_value(store, layout)?;
    }
    Ok(())
}

fn update_ws_session_binding(
    store: &Store,
    ctx: &WorkstreamActionContext,
    ws_id: &str,
    ws_status: &ResolvedWsStatus,
    next_parent_id: Option<&str>,
    existing: Option<&Workstream>,
) {
    if ws_status.is_closing {
        let _ = store.unbind_sessions_from_workstream(ws_id);
    } else if !ws_status.is_planned {
        let dir = ctx.effective_cwd.as_deref().or_else(|| {
            ctx.sess.as_ref().map(|s| {
                if !s.repo_root.is_empty() {
                    s.repo_root.as_str()
                } else {
                    s.cwd.as_str()
                }
            })
        });
        let parent_for_binding_guard =
            next_parent_id.or_else(|| existing.and_then(|w| w.parent_workstream_id.as_deref()));
        let preserve_parent_binding = parent_for_binding_guard.is_some_and(|pid| {
            ctx.sess
                .as_ref()
                .and_then(|s| s.bound_workstream_id.as_deref())
                == Some(pid)
                || dir
                    .and_then(|d| store.get_cwd_hint_workstream(d).ok().flatten())
                    .is_some_and(|w| w.id == pid)
        });
        if !preserve_parent_binding {
            let _ = store.bind_session_workstream(&ctx.sid, ws_id, dir);
        }
    }
}

fn build_ws_upsert_warnings_and_hint(
    store: &Store,
    input: &WsUpsertCommitInput,
) -> (Vec<String>, bool, Vec<String>, Option<String>) {
    let ws_id = input.ws_id.as_str();
    let ws_status = &input.ws_status;
    let next_parent_id = input.next_parent_id.as_deref();
    let unblocked_workstreams = if ws_status.is_closing {
        find_newly_unblocked_dependents(store, ws_id)
    } else {
        Vec::new()
    };
    let parent_all_children_done = ws_status.is_closing
        && next_parent_id.is_some_and(|pid| check_parent_all_children_done(store, pid));
    let mut warnings: Vec<String> = Vec::new();
    if ws_status.auto_promoted_planned {
        warnings.push("Top-level workstreams use 'active' or 'done'; automatically promoted status from 'planned' to 'active'.".to_string());
    }
    if input.structured_only {
        warnings.push("Updated decisions/next_steps without refreshing current_state; if stage or architecture milestones changed, update current_state so the Workstream Overview stays accurate.".to_string());
    }
    if input.pre_cap_count > kernel_core::models::MAX_WORKSTREAM_CAUTIONS {
        warnings.push(format!(
            "Workstream cautions capped at {} most recent items; run `{}` or `--remove-caution` to prune obsolete pitfalls.",
            kernel_core::models::MAX_WORKSTREAM_CAUTIONS,
            kernel_core::branding::DREAM_COMMAND
        ));
    }
    if ws_status.is_closing && input.cascades.remaining_open > 0 {
        warnings.push(format!(
            "Workstream closed with {} open todo(s) remaining; pass --complete-open-todos or --cancel-open-todos to cascade them.",
            input.cascades.remaining_open
        ));
    }
    if ws_status.is_closing {
        let (active_children, planned_children) = count_unfinished_children(store, ws_id);
        if active_children + planned_children > 0 {
            warnings.push(format!(
                "Workstream closed with {} active and {} planned child workstream(s) remaining; child workstreams were NOT force-closed.",
                active_children, planned_children
            ));
        }
    }
    let next_hint = if !unblocked_workstreams.is_empty() {
        Some(format!(
            "Newly unblocked child workstream(s): {} — activate via `chaosfold ws update <slug> --status active` or inspect full DAG via `chaosfold ws dag`.",
            unblocked_workstreams.join(", ")
        ))
    } else if parent_all_children_done {
        Some(
            "All child workstreams under the parent Master are now closed — review and close the Master workstream when ready.".to_string(),
        )
    } else {
        None
    };
    (
        unblocked_workstreams,
        parent_all_children_done,
        warnings,
        next_hint,
    )
}

fn resolve_ws_target_scope(
    req_scope: Option<&str>,
    existing: Option<&Workstream>,
    parent_ws: Option<&Workstream>,
    active_scope: &str,
) -> String {
    req_scope
        .map(str::trim)
        .filter(|s| !s.is_empty() && !kernel_core::scope::is_scope_filter_keyword(s))
        .map(ToString::to_string)
        .or_else(|| existing.map(|w| w.scope_id.clone()))
        .or_else(|| parent_ws.map(|p| p.scope_id.clone()))
        .unwrap_or_else(|| active_scope.to_string())
}

fn build_ws_core_scoped_ops(
    ctx: &WorkstreamActionContext,
    req: &mut WorkstreamManageBody,
    existing: Option<&Workstream>,
    prep: &mut WsResolvedPrep,
    target_scope: &str,
    now_ts: &str,
) -> Vec<(String, OpPayload)> {
    let op = build_ws_upsert_op(
        ctx,
        req,
        existing,
        WsUpsertOpMeta {
            ws_id: &prep.ws_id,
            slug: &prep.slug,
            cautions: std::mem::take(&mut prep.cautions),
            provenance: std::mem::take(&mut prep.dag.provenance),
            ws_status: &prep.ws_status,
            now_ts,
        },
    );
    vec![(target_scope.to_string(), op)]
}

fn build_ws_scoped_ops_bundle(
    store: &Store,
    ctx: &WorkstreamActionContext,
    req: &mut WorkstreamManageBody,
    existing: Option<&Workstream>,
    mut prep: WsResolvedPrep,
) -> Result<(WsScopedOpsBundle, String, String, ResolvedWsStatus), ControlPlaneError> {
    let target_scope = resolve_ws_target_scope(
        req.scope.as_deref(),
        existing,
        prep.dag.parent_ws_obj.as_ref(),
        &ctx.active_scope,
    );
    ctx.ambient_cap.ensure_entity_in_scope(
        store,
        "workstream",
        &prep.slug,
        &target_scope,
    )?;
    let target_scope_canon = store.resolve_canonical_scope(&target_scope);
    let scope_changed = existing
        .is_some_and(|w| store.resolve_canonical_scope(&w.scope_id) != target_scope_canon);
    let cascade_status = if req.complete_open_todos {
        Some("done")
    } else if req.cancel_open_todos {
        Some("cancelled")
    } else {
        None
    };
    let now_ts = now_utc_rfc3339();
    let mut scoped_ops = build_ws_core_scoped_ops(
        ctx,
        req,
        existing,
        &mut prep,
        &target_scope,
        &now_ts,
    );
    let mut rev_checks = Vec::new();
    let mut out = WsOpsOut {
        scoped_ops: &mut scoped_ops,
        rev_checks: &mut rev_checks,
    };
    let cascades = if existing.is_some() {
        append_ws_todo_cascade_ops(
            store,
            &ctx.ambient_cap,
            &prep.ws_id,
            &target_scope,
            cascade_status,
            scope_changed,
            &now_ts,
            &mut out,
        )?
    } else {
        TodoCascadeCounts::default()
    };
    let synced_parent_todo = append_parent_todo_sync_op(
        store,
        &ctx.ambient_cap,
        prep.ws_status.is_closing,
        prep.dag.next_parent_id.as_ref(),
        prep.dag.next_parent_todo_id.as_deref(),
        &now_ts,
        &mut out,
    )?;
    let bundle = WsScopedOpsBundle {
        scoped_ops,
        rev_checks,
        cascades,
        synced_parent_todo,
        next_parent_id: prep.dag.next_parent_id,
    };
    Ok((bundle, prep.ws_id, prep.slug, prep.ws_status))
}

fn validate_missing_ws_preconditions(
    key: &str,
    action: &str,
    explicit_rev: Option<&str>,
) -> Result<(), ControlPlaneError> {
    if action == "pin" || action == "unpin" {
        return Err(ControlPlaneError::NotFound(format!(
            "workstream not found: {}",
            key
        )));
    }
    if let Some(exp) = explicit_rev.filter(|r| !r.is_empty()) {
        return Err(ControlPlaneError::RevisionConflict {
            expected: exp.to_string(),
            actual: String::new(),
            current: serde_json::Value::Null,
        });
    }
    validate_safe_path_segment("workstream slug", key)
}

fn prepare_ws_upsert_locked(
    store: &Store,
    ctx: &WorkstreamActionContext,
    key: String,
    existing: Option<&Workstream>,
    explicit_rev: Option<&str>,
    mut req: WorkstreamManageBody,
) -> Result<WsUpsertCommitInput, ControlPlaneError> {
    if let Some(ex) = existing {
        ctx.ambient_cap
            .ensure_entity_in_scope(store, "workstream", &ex.slug, &ex.scope_id)?;
    } else {
        validate_missing_ws_preconditions(&key, &req.action, explicit_rev)?;
    }
    let structured_only = existing.is_some()
        && req.current_state.is_none()
        && (req.decisions.is_some() || req.next_steps.is_some());
    let ws_id = existing
        .map(|w| w.id.clone())
        .unwrap_or_else(|| format!("ws_{}", new_ulid()));
    let slug = existing.map(|w| w.slug.clone()).unwrap_or(key);
    let (cautions, pre_cap_count) = resolve_ws_cautions(&mut req, existing);
    let mut dag = resolve_ws_dag_and_provenance(store, &ctx.ambient_cap, &ws_id, &mut req, existing)?;
    let ws_status = resolve_ws_pin_and_status(
        &mut req,
        existing,
        &slug,
        &mut dag.provenance,
        dag.next_parent_id.as_deref(),
    )?;
    let (mut bundle, ws_id, slug, ws_status) = build_ws_scoped_ops_bundle(
        store,
        ctx,
        &mut req,
        existing,
        WsResolvedPrep {
            ws_id,
            slug,
            cautions,
            dag,
            ws_status,
        },
    )?;
    let primary_check = match explicit_rev {
        Some(rev) => RevisionCheck {
            target: RevisionTarget::Workstream(slug.clone()),
            expected_revision: rev.to_string(),
        },
        None => RevisionCheck {
            target: RevisionTarget::Workstream(
                existing
                    .map(|w| w.id.clone())
                    .unwrap_or_else(|| slug.clone()),
            ),
            expected_revision: existing.map(|w| w.revision.clone()).unwrap_or_default(),
        },
    };
    bundle.rev_checks.insert(0, primary_check);
    Ok(WsUpsertCommitInput {
        ws_id,
        structured_only,
        pre_cap_count,
        next_parent_id: bundle.next_parent_id,
        ws_status,
        scoped_ops: bundle.scoped_ops,
        rev_checks: bundle.rev_checks,
        cascades: bundle.cascades,
        synced_parent_todo: bundle.synced_parent_todo,
    })
}

fn collect_changed_todos(
    outcome_todos: &std::collections::HashMap<String, kernel_core::models::Todo>,
    rev_checks: &[RevisionCheck],
) -> Vec<ChangedTodo> {
    let pre_todo_revs: std::collections::HashMap<&str, &str> = rev_checks
        .iter()
        .filter_map(|rc| match &rc.target {
            RevisionTarget::Todo(tid) => Some((tid.as_str(), rc.expected_revision.as_str())),
            _ => None,
        })
        .collect();
    let mut changed: Vec<ChangedTodo> = outcome_todos
        .values()
        .filter(|t| pre_todo_revs.get(t.id.as_str()).copied() != Some(t.revision.as_str()))
        .map(|t| ChangedTodo {
            id: t.id.clone(),
            workstream_id: t.workstream_id.clone(),
            revision: t.revision.clone(),
        })
        .collect();
    changed.sort_by(|a, b| a.id.cmp(&b.id));
    changed
}

type CommittedWsUpsert = (
    Option<Workstream>,
    WsUpsertCommitInput,
    Option<Workstream>,
    Vec<ChangedTodo>,
);

fn commit_ws_upsert_cas(
    store: &Store,
    facts: &RequestFacts,
    ctx: &WorkstreamActionContext,
    key: &str,
    explicit_rev: Option<&str>,
    req: &WorkstreamManageBody,
) -> Result<CommittedWsUpsert, ControlPlaneError> {
    let committed = commit_with_implicit_cas(explicit_rev, |exp| {
        let existing = store.get_workstream_by_id_or_slug(key)?;
        let mut prepared = match prepare_ws_upsert_locked(
            store, ctx, key.to_string(), existing.as_ref(), exp, req.clone(),
        ) {
            Ok(p) => p,
            Err(err) => return Ok(Err(err)),
        };
        let ops = std::mem::take(&mut prepared.scoped_ops);
        let outcome = store.commit_scoped_ops_checked_many_with_outcome(
            facts.actor.clone(), ops, &prepared.rev_checks,
        )?;
        let committed_ws = outcome.workstreams.get(&prepared.ws_id).cloned();
        if let Some(ref ws) = committed_ws {
            prepared.ws_id = ws.id.clone();
        }
        let changed_todos = collect_changed_todos(&outcome.todos, &prepared.rev_checks);
        Ok(Ok((existing, prepared, committed_ws, changed_todos)))
    });
    match committed {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(err)) => Err(err),
        Err(e) => {
            let current = store
                .get_workstream_by_id_or_slug(key)
                .ok()
                .flatten()
                .filter(|w| ctx.ambient_cap.matches(&store.resolve_canonical_scope(&w.scope_id)));
            Err(ControlPlaneError::from_revision_or_internal(e, json!(current)))
        }
    }
}

pub fn upsert_workstream(
    store: &Store,
    _permit: WorkstreamWritePermit<'_>,
    facts: &RequestFacts,
    ctx: &WorkstreamActionContext,
    mut req: WorkstreamManageBody,
) -> Result<WorkstreamWriteResult, ControlPlaneError> {
    guard_workstream_upsert_req(store, &mut req)?;
    let target_key = req
        .slug
        .clone()
        .or_else(|| ctx.sess.as_ref().and_then(|s| s.bound_workstream_id.clone()));
    let Some(key) = target_key.filter(|s| !s.trim().is_empty()) else {
        return Err(ControlPlaneError::BadRequest(
            "slug is required (or bind a workstream first)".into(),
        ));
    };
    let explicit_rev = facts
        .resolve_precondition(req.expected_revision.as_deref())?
        .to_optional_revision();
    let (existing, prepared, committed_ws, changed_todos) =
        commit_ws_upsert_cas(store, facts, ctx, &key, explicit_rev.as_deref(), &req)?;
    let previous_parent_workstream_id = existing
        .as_ref()
        .and_then(|w| w.parent_workstream_id.clone());
    update_ws_session_binding(
        store,
        ctx,
        &prepared.ws_id,
        &prepared.ws_status,
        prepared.next_parent_id.as_deref(),
        existing.as_ref(),
    );
    let (unblocked_workstreams, parent_all_children_done, warnings, next_hint) =
        build_ws_upsert_warnings_and_hint(store, &prepared);
    let parent_workstream_id = committed_ws
        .as_ref()
        .map(|w| w.parent_workstream_id.clone())
        .unwrap_or(prepared.next_parent_id);
    Ok(WorkstreamWriteResult {
        ws_id: prepared.ws_id,
        workstream: committed_ws,
        session_id: ctx.sid.clone(),
        parent_workstream_id,
        previous_parent_workstream_id,
        changed_todos,
        completed_todos_count: prepared.cascades.completed,
        cancelled_todos_count: prepared.cascades.cancelled,
        migrated_todos_count: prepared.cascades.migrated,
        synced_parent_todo: prepared.synced_parent_todo,
        unblocked_workstreams,
        parent_all_children_done,
        next_hint,
        warnings,
    })
}
