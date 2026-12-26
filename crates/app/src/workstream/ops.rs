//! Closed `OpPayload::WorkstreamUpsert` factory and Workstream/Todo cascade op builders (`Step A2`).

use super::dag::resolve_and_validate_dag_refs;
use super::dto::{WorkstreamActionContext, WorkstreamManageBody};
use super::linked_assets::resolve_workstream_linked_assets;
use crate::common::ControlPlaneError;
use kernel_core::models::Workstream;
use kernel_core::ops::OpPayload;
use kernel_store::{RevisionCheck, RevisionTarget, Store};
use serde_json::{json, Value};
use std::collections::HashSet;

pub(super) struct ResolvedWsDag {
    pub next_parent_id: Option<String>,
    pub next_parent_todo_id: Option<String>,
    pub parent_ws_obj: Option<Workstream>,
    pub provenance: Value,
}

pub(super) struct ResolvedWsStatus {
    pub status: String,
    pub is_closing: bool,
    pub is_planned: bool,
    pub auto_promoted_planned: bool,
}

#[derive(Default)]
pub(super) struct TodoCascadeCounts {
    pub completed: usize,
    pub cancelled: usize,
    pub migrated: usize,
    pub remaining_open: usize,
}

pub(super) fn resolve_ws_cautions(
    req: &mut WorkstreamManageBody,
    existing: Option<&Workstream>,
) -> (Vec<String>, usize) {
    let mut raw_cautions = req
        .cautions
        .take()
        .or_else(|| existing.map(|w| w.cautions.clone()))
        .unwrap_or_default();
    if !req.remove_cautions.is_empty() {
        let needles: Vec<String> = req
            .remove_cautions
            .iter()
            .map(|s| s.trim().to_lowercase())
            .filter(|s| !s.is_empty())
            .collect();
        raw_cautions.retain(|c| {
            let cl = c.to_lowercase();
            !needles.iter().any(|n| cl == *n || cl.contains(n))
        });
    }
    raw_cautions.extend(std::mem::take(&mut req.add_cautions));
    let pre_cap_count = raw_cautions
        .iter()
        .filter(|s| {
            !s.trim()
                .trim_start_matches(['-', '*', '•', ' '])
                .trim()
                .is_empty()
        })
        .count();
    let cautions = kernel_core::models::normalize_workstream_cautions(raw_cautions);
    (cautions, pre_cap_count)
}

fn resolve_ws_parent_todo_id(
    store: &Store,
    req_parent_todo_id: Option<&str>,
    next_parent_id: Option<&str>,
    existing: Option<&Workstream>,
) -> Result<Option<String>, ControlPlaneError> {
    match req_parent_todo_id {
        Some(s) if s.trim().is_empty() => Ok(None),
        Some(s) => {
            let tid = s.trim();
            let Some(parent_id) = next_parent_id else {
                return Err(ControlPlaneError::BadRequest(
                    "parent_todo_id requires a parent workstream".into(),
                ));
            };
            let Some(pt) = store
                .get_todo(tid)
                .map_err(|e| ControlPlaneError::Internal(e.to_string()))?
            else {
                return Err(ControlPlaneError::BadRequest(format!(
                    "parent todo not found: {}",
                    tid
                )));
            };
            if pt.workstream_id.as_deref() != Some(parent_id) {
                return Err(ControlPlaneError::BadRequest(format!(
                    "parent todo '{}' does not belong to parent workstream '{}'",
                    tid, parent_id
                )));
            }
            Ok(Some(tid.to_string()))
        }
        None if next_parent_id.is_none() => Ok(None),
        None => {
            let prev_parent = existing.and_then(|w| w.parent_workstream_id.as_deref());
            if prev_parent == next_parent_id {
                Ok(existing.and_then(|w| w.parent_todo_id.clone()))
            } else {
                Ok(None)
            }
        }
    }
}

fn collect_ws_raw_deps(
    store: &Store,
    req: &mut WorkstreamManageBody,
    existing: Option<&Workstream>,
) -> Vec<String> {
    let mut raw_deps: Vec<String> = req
        .depends_on
        .take()
        .or_else(|| existing.map(|w| w.depends_on.clone()))
        .unwrap_or_default();
    if !req.remove_depends_on.is_empty() {
        let remove_ids: HashSet<String> = req
            .remove_depends_on
            .iter()
            .flat_map(|r| {
                let t = r.trim().to_string();
                let resolved = store
                    .get_workstream_by_id_or_slug(&t)
                    .ok()
                    .flatten()
                    .map(|w| w.id);
                std::iter::once(t).chain(resolved)
            })
            .collect();
        raw_deps.retain(|d| !remove_ids.contains(d));
    }
    raw_deps.extend(std::mem::take(&mut req.add_depends_on));
    raw_deps
}

pub(super) fn resolve_ws_dag_and_provenance(
    store: &Store,
    ws_id: &str,
    req: &mut WorkstreamManageBody,
    existing: Option<&Workstream>,
) -> Result<ResolvedWsDag, ControlPlaneError> {
    let mut provenance = existing
        .map(|w| w.provenance.clone())
        .unwrap_or_else(|| json!({}));
    let raw_parent = match req.parent_workstream.as_deref() {
        Some(s) if s.trim().is_empty() => None,
        Some(s) => Some(s.trim().to_string()),
        None => existing.and_then(|w| w.parent_workstream_id.clone()),
    };
    let raw_deps = collect_ws_raw_deps(store, req, existing);

    let (next_parent_id, next_depends_on) =
        resolve_and_validate_dag_refs(store, ws_id, raw_parent.as_deref(), &raw_deps)
            .map_err(ControlPlaneError::BadRequest)?;
    let parent_ws_obj = next_parent_id
        .as_deref()
        .map(|pid| {
            store
                .get_workstream_by_id_or_slug(pid)
                .map_err(|e| ControlPlaneError::Internal(e.to_string()))
        })
        .transpose()?
        .flatten();
    let next_parent_todo_id = resolve_ws_parent_todo_id(
        store,
        req.parent_todo_id.as_deref(),
        next_parent_id.as_deref(),
        existing,
    )?;
    kernel_core::models::write_ws_dag_provenance(
        &mut provenance,
        next_parent_id.as_deref(),
        next_parent_todo_id.as_deref(),
        &next_depends_on,
    );
    let existing_linked_assets = existing
        .map(|w| w.linked_asset_uris.as_slice())
        .unwrap_or(&[]);
    let next_linked_assets = resolve_workstream_linked_assets(
        store,
        existing_linked_assets,
        req.linked_assets.take(),
        &req.add_assets,
        &req.remove_assets,
    )?;
    kernel_core::models::write_ws_linked_assets_provenance(&mut provenance, &next_linked_assets);
    super::swimlane::write_ws_stage_provenance(&mut provenance, req.stage.as_deref());

    Ok(ResolvedWsDag {
        next_parent_id,
        next_parent_todo_id,
        parent_ws_obj,
        provenance,
    })
}

pub(super) fn resolve_ws_pin_and_status(
    req: &mut WorkstreamManageBody,
    existing: Option<&Workstream>,
    slug: &str,
    provenance: &mut Value,
    next_parent_id: Option<&str>,
) -> Result<ResolvedWsStatus, ControlPlaneError> {
    let requested_pinned = match req.action.as_str() {
        "pin" => Some(true),
        "unpin" => Some(false),
        _ => req.pinned,
    };
    let next_pinned = requested_pinned.unwrap_or_else(|| existing.is_some_and(|w| w.pinned));
    if next_pinned && next_parent_id.is_some() {
        return Err(ControlPlaneError::BadRequest(
            "only top-level workstreams can be pinned; unpin first before attaching to a parent master workstream".into(),
        ));
    }
    if next_pinned
        && req
            .status
            .as_deref()
            .is_some_and(kernel_core::models::is_closed_workstream_status)
    {
        return Err(ControlPlaneError::ConflictMessage(format!(
            "workstream '{}' is pinned as a standing active stream and cannot be marked done; unpin it first",
            slug
        )));
    }
    kernel_core::models::write_ws_pinned_provenance(provenance, next_pinned);

    if req.complete_open_todos && req.cancel_open_todos {
        return Err(ControlPlaneError::BadRequest(
            "cannot pass both complete_open_todos and cancel_open_todos".into(),
        ));
    }
    if next_parent_id.is_none() && req.status.as_deref() == Some("planned") {
        return Err(ControlPlaneError::BadRequest(
            "status 'planned' is only supported on child workstreams (pass --parent <master>); top-level workstreams use 'active' or 'done'".into(),
        ));
    }
    let raw_status = req
        .status
        .take()
        .or_else(|| existing.map(|w| w.status.clone()))
        .unwrap_or_else(|| "active".into());
    let auto_reopened_pinned =
        next_pinned && kernel_core::models::is_closed_workstream_status(&raw_status);
    let auto_promoted_planned = next_parent_id.is_none() && raw_status == "planned";
    let status = if auto_reopened_pinned || auto_promoted_planned {
        "active".to_string()
    } else {
        raw_status
    };
    let is_closing = kernel_core::models::is_closed_workstream_status(&status);
    let is_planned = status == "planned";
    Ok(ResolvedWsStatus {
        status,
        is_closing,
        is_planned,
        auto_promoted_planned,
    })
}

pub(super) struct WsOpsOut<'a> {
    pub scoped_ops: &'a mut Vec<(String, OpPayload)>,
    pub rev_checks: &'a mut Vec<RevisionCheck>,
}

pub(super) fn append_ws_todo_cascade_ops(
    store: &Store,
    ws_id: &str,
    target_scope: &str,
    cascade_status: Option<&str>,
    scope_changed: bool,
    now_ts: &str,
    out: &mut WsOpsOut<'_>,
) -> anyhow::Result<TodoCascadeCounts> {
    let mut counts = TodoCascadeCounts::default();
    let linked_todos = store.list_all_todos_for_workstream(ws_id)?;
    if cascade_status.is_some() || scope_changed {
        let linked_tuples: Vec<(&str, &str, &str)> = linked_todos
            .iter()
            .map(|t| (t.id.as_str(), t.status.as_str(), t.revision.as_str()))
            .collect();
        out.rev_checks.push(RevisionCheck {
            target: RevisionTarget::WorkstreamLinkedTodos(ws_id.to_string()),
            expected_revision: kernel_store::compute_linked_todos_state_token(&linked_tuples),
        });
    }
    for t in linked_todos {
        let is_open = t.status != "done" && t.status != "cancelled";
        let next_status = if is_open {
            cascade_status.unwrap_or(t.status.as_str())
        } else {
            t.status.as_str()
        };
        let status_changed = next_status != t.status;
        let todo_scope_changed = scope_changed && t.scope_id != target_scope;
        if status_changed || todo_scope_changed {
            out.rev_checks.push(RevisionCheck {
                target: RevisionTarget::Todo(t.id.clone()),
                expected_revision: t.revision.clone(),
            });
            out.scoped_ops.push((
                target_scope.to_string(),
                OpPayload::TodoUpsert {
                    id: t.id,
                    workstream_id: t.workstream_id,
                    title: t.title,
                    description: t.description,
                    status: next_status.to_string(),
                    priority: t.priority,
                    blocker_reason: t.blocker_reason,
                    due_at: t.due_at,
                    tags: t.tags,
                    source: t.source,
                    attachments: t.attachments,
                    timestamp: now_ts.to_string(),
                },
            ));
            if status_changed {
                if next_status == "done" {
                    counts.completed += 1;
                } else {
                    counts.cancelled += 1;
                }
            }
            if todo_scope_changed {
                counts.migrated += 1;
            }
        } else if is_open {
            counts.remaining_open += 1;
        }
    }
    Ok(counts)
}

pub(super) fn append_parent_todo_sync_op(
    store: &Store,
    is_closing: bool,
    next_parent_id: Option<&String>,
    next_parent_todo_id: Option<&str>,
    now_ts: &str,
    out: &mut WsOpsOut<'_>,
) -> Option<String> {
    if !is_closing {
        return None;
    }
    let pt = next_parent_todo_id
        .and_then(|pt_id| store.get_todo(pt_id).ok().flatten())
        .filter(|pt| {
            pt.status != "done"
                && pt.status != "cancelled"
                && next_parent_id.is_some()
                && pt.workstream_id.as_ref() == next_parent_id
        })?;
    out.rev_checks.push(RevisionCheck {
        target: RevisionTarget::Todo(pt.id.clone()),
        expected_revision: pt.revision.clone(),
    });
    out.scoped_ops.push((
        pt.scope_id.clone(),
        OpPayload::TodoUpsert {
            id: pt.id.clone(),
            workstream_id: pt.workstream_id,
            title: pt.title,
            description: pt.description,
            status: "done".into(),
            priority: pt.priority,
            blocker_reason: pt.blocker_reason,
            due_at: pt.due_at,
            tags: pt.tags,
            source: pt.source,
            attachments: pt.attachments,
            timestamp: now_ts.to_string(),
        },
    ));
    Some(pt.id)
}

pub(super) struct WsUpsertOpMeta<'a> {
    pub ws_id: &'a str,
    pub slug: &'a str,
    pub cautions: Vec<String>,
    pub provenance: Value,
    pub ws_status: &'a ResolvedWsStatus,
    pub now_ts: &'a str,
}

pub(super) fn build_ws_upsert_op(
    ctx: &WorkstreamActionContext,
    req: &mut WorkstreamManageBody,
    existing: Option<&Workstream>,
    meta: WsUpsertOpMeta<'_>,
) -> OpPayload {
    let mut repo_refs = existing.map(|w| w.repo_refs.clone()).unwrap_or_default();
    if !meta.ws_status.is_closing && !meta.ws_status.is_planned {
        if let Some(s) = &ctx.sess {
            let d = if !s.repo_root.is_empty() {
                &s.repo_root
            } else {
                &s.cwd
            };
            if !d.is_empty() && !repo_refs.contains(d) {
                repo_refs.push(d.clone());
            }
        }
    }
    OpPayload::WorkstreamUpsert {
        id: meta.ws_id.to_string(),
        slug: meta.slug.to_string(),
        title: req
            .title
            .take()
            .or_else(|| existing.map(|w| w.title.clone()))
            .unwrap_or_else(|| meta.slug.to_string()),
        status: meta.ws_status.status.clone(),
        goal: req
            .goal
            .take()
            .or_else(|| existing.map(|w| w.goal.clone()))
            .unwrap_or_default(),
        current_state: req
            .current_state
            .take()
            .or_else(|| existing.map(|w| w.current_state.clone()))
            .unwrap_or_default(),
        cautions: meta.cautions,
        decisions: req
            .decisions
            .take()
            .or_else(|| existing.map(|w| w.decisions.clone()))
            .unwrap_or_default(),
        blockers: req
            .blockers
            .take()
            .or_else(|| existing.map(|w| w.blockers.clone()))
            .unwrap_or_default(),
        open_questions: req
            .open_questions
            .take()
            .or_else(|| existing.map(|w| w.open_questions.clone()))
            .unwrap_or_default(),
        next_steps: req
            .next_steps
            .take()
            .or_else(|| existing.map(|w| w.next_steps.clone()))
            .unwrap_or_default(),
        touched_files: req
            .touched_files
            .take()
            .or_else(|| existing.map(|w| w.touched_files.clone()))
            .unwrap_or_default(),
        provenance: meta.provenance,
        repo_refs,
        canvas_layout: req
            .canvas_layout
            .take()
            .or_else(|| existing.map(|w| w.canvas_layout.clone()))
            .unwrap_or_else(|| json!({})),
        timestamp: meta.now_ts.to_string(),
    }
}

pub(super) fn build_compact_ws_upsert_op(
    ws: Workstream,
    req: WorkstreamManageBody,
    new_summary: String,
    now_ts: String,
) -> OpPayload {
    OpPayload::WorkstreamUpsert {
        id: ws.id,
        slug: ws.slug,
        title: ws.title,
        status: ws.status,
        goal: req.goal.unwrap_or(ws.goal),
        current_state: new_summary,
        cautions: req.cautions.unwrap_or(ws.cautions),
        decisions: req.decisions.unwrap_or(ws.decisions),
        blockers: req.blockers.unwrap_or(ws.blockers),
        open_questions: req.open_questions.unwrap_or(ws.open_questions),
        next_steps: req.next_steps.unwrap_or(ws.next_steps),
        touched_files: req.touched_files.unwrap_or(ws.touched_files),
        provenance: ws.provenance,
        repo_refs: ws.repo_refs,
        canvas_layout: ws.canvas_layout,
        timestamp: now_ts,
    }
}

/// Build an `OpPayload::WorkstreamUpsert` reopening a closed workstream when a live todo attaches.
pub(crate) fn build_reopen_closed_workstream_op(
    is_live_todo: bool,
    linked_ws: Option<&Workstream>,
    now_ts: String,
) -> Option<(String, OpPayload, String, String)> {
    if !is_live_todo {
        return None;
    }
    let ws = linked_ws?;
    if !matches!(ws.status.as_str(), "done" | "completed" | "archived") {
        return None;
    }
    Some((
        ws.scope_id.clone(),
        OpPayload::WorkstreamUpsert {
            id: ws.id.clone(),
            slug: ws.slug.clone(),
            title: ws.title.clone(),
            status: "active".into(),
            goal: ws.goal.clone(),
            current_state: ws.current_state.clone(),
            cautions: ws.cautions.clone(),
            decisions: ws.decisions.clone(),
            blockers: ws.blockers.clone(),
            open_questions: ws.open_questions.clone(),
            next_steps: ws.next_steps.clone(),
            touched_files: ws.touched_files.clone(),
            provenance: ws.provenance.clone(),
            repo_refs: ws.repo_refs.clone(),
            canvas_layout: ws.canvas_layout.clone(),
            timestamp: now_ts,
        },
        ws.id.clone(),
        ws.revision.clone(),
    ))
}

/// Build an `OpPayload::WorkstreamUpsert` updating only normalized cautions (used by reflection apply).
pub fn build_ws_cautions_update_op(ws: Workstream, cautions: Vec<String>, now_ts: String) -> OpPayload {
    OpPayload::WorkstreamUpsert {
        id: ws.id,
        slug: ws.slug,
        title: ws.title,
        status: ws.status,
        goal: ws.goal,
        current_state: ws.current_state,
        cautions,
        decisions: ws.decisions,
        blockers: ws.blockers,
        open_questions: ws.open_questions,
        next_steps: ws.next_steps,
        touched_files: ws.touched_files,
        provenance: ws.provenance,
        repo_refs: ws.repo_refs,
        canvas_layout: ws.canvas_layout,
        timestamp: now_ts,
    }
}
