//! Workstream `add_ref` and `compact` application use cases (`Step A2`).

use super::dto::{
    WorkstreamActionContext, WorkstreamManageBody, WorkstreamRefWriteResult, WorkstreamWritePermit,
};
use super::ops::build_compact_ws_upsert_op;
use crate::common::{
    commit_with_implicit_cas, count_numeric_markdown_table_rows, guard_opt_mut, guard_opt_vec_mut,
    validate_safe_path_segment, ControlPlaneError, RequestFacts,
};
use kernel_core::models::{new_ulid, now_utc_rfc3339, Workstream};
use kernel_core::ops::OpPayload;
use kernel_store::{RevisionCheck, RevisionTarget, Store};
use serde_json::json;

fn guard_workstream_ref_req(
    store: &Store,
    req: &mut WorkstreamManageBody,
) -> Result<(), ControlPlaneError> {
    guard_opt_mut(store, &mut req.ref_name)?;
    guard_opt_mut(store, &mut req.ref_description)?;
    guard_opt_mut(store, &mut req.ref_content)?;
    guard_opt_mut(store, &mut req.current_state)?;
    guard_opt_mut(store, &mut req.goal)?;
    guard_opt_vec_mut(store, &mut req.cautions)?;
    guard_opt_vec_mut(store, &mut req.decisions)?;
    guard_opt_vec_mut(store, &mut req.blockers)?;
    guard_opt_vec_mut(store, &mut req.open_questions)?;
    guard_opt_vec_mut(store, &mut req.next_steps)?;
    Ok(())
}

fn build_compact_ops(
    ws: Workstream,
    req: WorkstreamManageBody,
    now: String,
) -> Result<Vec<OpPayload>, ControlPlaneError> {
    let archive_name = req
        .ref_name
        .clone()
        .unwrap_or_else(|| format!("compacted-{}-{}.md", &now[..10], new_ulid()));
    validate_safe_path_segment("ref name", &archive_name)?;
    let new_summary = req
        .current_state
        .clone()
        .unwrap_or_else(|| ws.current_state.chars().take(1500).collect());
    let add_ref = OpPayload::WorkstreamAddRef {
        ref_id: format!("ref_{}", new_ulid()),
        workstream_id: ws.id.clone(),
        name: archive_name,
        description: "Archived pre-compaction context detail".into(),
        kind: "compacted_snapshot".into(),
        content_md: ws.current_state.clone(),
        metadata: json!({}),
        timestamp: now.clone(),
    };
    let upsert = build_compact_ws_upsert_op(ws, req, new_summary, now);
    Ok(vec![add_ref, upsert])
}

fn build_add_ref_op(
    ws: &Workstream,
    req: WorkstreamManageBody,
    now: String,
    has_structured_artifacts: bool,
) -> Result<(OpPayload, Vec<String>), ControlPlaneError> {
    let name = req
        .ref_name
        .unwrap_or_else(|| format!("ref-{}.md", new_ulid()));
    validate_safe_path_segment("ref name", &name)?;
    let ref_desc = req.ref_description.unwrap_or_default();
    let content = req.ref_content.unwrap_or_default();
    let mut ref_warnings = Vec::new();
    let num_table_rows = count_numeric_markdown_table_rows(&content);
    if num_table_rows >= 8 && !has_structured_artifacts {
        ref_warnings.push(format!(
            "Reference '{}' contains a {}-row numeric Markdown table while workstream '{}' has 0 structured artifacts. Consider also saving the underlying rows via `chaosfold data put @ws/<name>` so future turns can SQL-query and diff versions.",
            name, num_table_rows, ws.slug
        ));
    }
    let op = OpPayload::WorkstreamAddRef {
        ref_id: format!("ref_{}", new_ulid()),
        workstream_id: ws.id.clone(),
        name,
        description: ref_desc,
        kind: "reference".into(),
        content_md: content,
        metadata: json!({}),
        timestamp: now,
    };
    Ok((op, ref_warnings))
}

fn attempt_ref_or_compact_once(
    store: &Store,
    facts: &RequestFacts,
    ctx: &WorkstreamActionContext,
    key: &str,
    req: &WorkstreamManageBody,
    exp: Option<&str>,
    has_structured_artifacts: &impl Fn(&Workstream) -> bool,
) -> anyhow::Result<Result<(String, Option<Workstream>, Vec<String>, bool), ControlPlaneError>> {
    let Some(ws) = store.get_workstream_by_id_or_slug(key)? else {
        return Ok(Err(ControlPlaneError::NotFound(format!(
            "workstream not found: {}",
            key
        ))));
    };
    if let Err(err) = ctx
        .read_cap
        .ensure_entity_in_scope(store, "workstream", &ws.slug, &ws.scope_id)
    {
        return Ok(Err(err));
    }
    let ws_id = ws.id.clone();
    let ws_scope_id = ws.scope_id.clone();
    let before_rev = ws.revision.clone();
    let expected_revision = exp.map(str::to_string).unwrap_or_else(|| ws.revision.clone());
    let now = now_utc_rfc3339();
    let is_compact = req.action == "compact";
    let (ops, ref_warnings) = if is_compact {
        match build_compact_ops(ws, req.clone(), now) {
            Ok(ops) => (ops, Vec::new()),
            Err(err) => return Ok(Err(err)),
        }
    } else {
        let has_arts = has_structured_artifacts(&ws);
        match build_add_ref_op(&ws, req.clone(), now, has_arts) {
            Ok((op, warnings)) => (vec![op], warnings),
            Err(err) => return Ok(Err(err)),
        }
    };
    let chk = RevisionCheck {
        target: RevisionTarget::Workstream(ws_id.clone()),
        expected_revision,
    };
    let outcome = store.commit_ops_checked_with_outcome(
        facts.actor.clone(),
        Some(ws_scope_id.as_str()),
        ops,
        &chk,
    )?;
    if outcome
        .workstream_refs
        .iter()
        .any(|r| r.suppressed_by_tombstone)
    {
        return Ok(Err(ControlPlaneError::ConflictMessage(format!(
            "workstream ref write for '{}' was suppressed by a newer tombstone",
            ws_id
        ))));
    }
    let committed_ws = outcome.workstreams.get(&ws_id).cloned();
    let canonical_ws_id = committed_ws
        .as_ref()
        .map(|w| w.id.clone())
        .or_else(|| {
            outcome
                .workstream_refs
                .first()
                .map(|r| r.canonical_workstream_id.clone())
        })
        .unwrap_or(ws_id);
    let ref_changed = outcome.workstream_refs.iter().any(|r| r.changed);
    let ws_changed = committed_ws
        .as_ref()
        .is_some_and(|w| w.revision != before_rev);
    let changed = ref_changed || (is_compact && ws_changed);
    Ok(Ok((canonical_ws_id, committed_ws, ref_warnings, changed)))
}

pub fn add_ref_or_compact_workstream(
    store: &Store,
    _permit: WorkstreamWritePermit<'_>,
    facts: &RequestFacts,
    ctx: &WorkstreamActionContext,
    mut req: WorkstreamManageBody,
    has_structured_artifacts: impl Fn(&Workstream) -> bool,
) -> Result<WorkstreamRefWriteResult, ControlPlaneError> {
    let target_key = req
        .slug
        .clone()
        .or_else(|| ctx.sess.as_ref().and_then(|s| s.bound_workstream_id.clone()));
    let Some(key) = target_key else {
        return Err(ControlPlaneError::BadRequest(
            "slug or bound workstream required".into(),
        ));
    };
    guard_workstream_ref_req(store, &mut req)?;
    let explicit_rev = facts
        .resolve_precondition(req.expected_revision.as_deref())?
        .to_optional_revision();
    let committed = commit_with_implicit_cas(explicit_rev.as_deref(), |exp| {
        attempt_ref_or_compact_once(store, facts, ctx, &key, &req, exp, &has_structured_artifacts)
    });
    let (ws_id, workstream, warnings, changed) = match committed {
        Ok(Ok(v)) => v,
        Ok(Err(err)) => return Err(err),
        Err(e) => {
            let current = store
                .get_workstream_by_id_or_slug(&key)
                .ok()
                .flatten()
                .filter(|w| ctx.read_cap.matches(&store.resolve_canonical_scope(&w.scope_id)));
            return Err(ControlPlaneError::from_revision_or_internal(e, json!(current)));
        }
    };
    let (refs, refs_total) = store
        .search_workstream_refs(&ws_id, None, 25, 0)
        .unwrap_or_default();
    Ok(WorkstreamRefWriteResult {
        ws_id,
        workstream,
        refs,
        refs_total,
        warnings,
        changed,
    })
}
