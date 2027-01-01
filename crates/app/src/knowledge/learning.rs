//! Sole application-layer `OpPayload::LearningUpdateStatus` factory and Learning write services.

use super::dto::{
    ArchiveLearningsBatchInput, ArchiveLearningsBatchOutcome, CaptureLearningInput,
    CaptureLearningOutcome, UpdateLearningStatusInput, UpdateLearningStatusOutcome,
};
use crate::common::{
    commit_with_implicit_cas, guard_fields_mut, resolve_effective_session_id,
    resolve_optional_workstream_id, session_bound_workstream_id, CallerReadCap, CallerScopeCap,
    ControlPlaneError, RequestFacts, ScopePreset, WriteScopeTarget,
};
use kernel_core::branding::DEFAULT_SCOPE_ID;
use kernel_core::models::{new_ulid, now_utc_rfc3339, LearningRecord};
use kernel_core::ops::OpPayload;
use kernel_store::{
    compute_learning_state_token, learning_state_check, merge_promoted_memory_ids, MonotonicOp,
    RevisionCheck, RevisionTarget, Store,
};
use serde_json::json;

fn make_learning_status_op(
    id: String,
    status: String,
    promoted_memory_ids: Vec<String>,
) -> OpPayload {
    OpPayload::LearningUpdateStatus {
        id,
        status,
        promoted_memory_ids,
    }
}

/// Build `OpPayload::LearningUpdateStatus` and its `RevisionTarget::LearningState` check
/// directly from an already-validated `LearningRecord` snapshot so no second store read
/// can introduce a TOCTOU gap between eligibility checks and CAS commit (`S7_01`).
pub fn build_learning_status_op_from_record(
    rec: &LearningRecord,
    target_status: &str,
    add_promoted: &[String],
) -> (OpPayload, RevisionCheck) {
    let chk = learning_state_check(rec);
    let merged = merge_promoted_memory_ids(&rec.promoted_memory_ids, add_promoted);
    (
        make_learning_status_op(rec.id.clone(), target_status.into(), merged),
        chk,
    )
}

/// Sole semantic authority constructing `OpPayload::LearningUpdateStatus` paired with its
/// conditional `RevisionTarget::LearningState` check (shared by `learning`, `upsert`, and `reflection`).
pub fn build_conditional_learning_status_op(
    store: &Store,
    id: &str,
    target_status: &str,
    add_promoted: &[String],
) -> Result<(OpPayload, RevisionCheck), ControlPlaneError> {
    let existing = store
        .get_learning(id)
        .map_err(|e| ControlPlaneError::from_commit_error(e, serde_json::Value::Null))?;
    match existing {
        Some(rec) => Ok(build_learning_status_op_from_record(
            &rec,
            target_status,
            add_promoted,
        )),
        None => Ok((
            make_learning_status_op(id.to_string(), target_status.into(), add_promoted.to_vec()),
            RevisionCheck {
                target: RevisionTarget::LearningState(id.to_string()),
                expected_revision: String::new(),
            },
        )),
    }
}

fn resolve_learning_workstream(
    store: &Store,
    facts: &RequestFacts,
    cap: &CallerScopeCap,
    workstream_id: Option<&str>,
    scope_id: Option<&str>,
) -> Result<(Option<String>, String, String), ControlPlaneError> {
    let explicit_ws = resolve_optional_workstream_id(store, workstream_id)?;
    let explicit_scope = WriteScopeTarget::try_from_optional(store, scope_id)?
        .map(WriteScopeTarget::into_string);
    let active_scope = cap.active_scope();
    let (sid, explicit_sid) = resolve_effective_session_id(
        store,
        facts.header_session_id.as_deref(),
        facts.header_cwd.as_deref(),
        active_scope,
    );
    let ws_id = if explicit_ws.is_some() {
        explicit_ws
    } else if explicit_scope.as_deref() == Some(DEFAULT_SCOPE_ID) {
        None
    } else {
        session_bound_workstream_id(
            store,
            &sid,
            explicit_sid,
            facts.header_cwd.as_deref(),
            cap.read_cap(),
        )
    };
    let ambient_cap = cap.ambient_read_cap(store, true)?;
    let linked_ws = match ws_id.as_deref() {
        Some(id) => store
            .get_workstream_by_id_or_slug(id)
            .map_err(|e| ControlPlaneError::from_commit_error(e, serde_json::Value::Null))?,
        None => None,
    };
    if let Some(ws) = linked_ws.as_ref() {
        ambient_cap.ensure_entity_in_scope(store, "workstream", &ws.slug, &ws.scope_id)?;
    }
    let source_slug = linked_ws
        .as_ref()
        .map(|ws| ws.slug.clone())
        .unwrap_or_default();
    let ws_scope = match linked_ws.as_ref() {
        Some(ws) => WriteScopeTarget::try_from_optional(store, Some(&ws.scope_id))?
            .map(WriteScopeTarget::into_string),
        None => None,
    };
    let target_scope = match explicit_scope.or(ws_scope) {
        Some(s) => s,
        None => cap.write_target(store, None)?.into_string(),
    };
    ambient_cap.ensure_entity_in_scope(
        store,
        "learning",
        if source_slug.is_empty() { "learning" } else { &source_slug },
        &target_scope,
    )?;
    Ok((ws_id, source_slug, target_scope))
}

pub fn capture_learning_with_cap(
    store: &Store,
    facts: &RequestFacts,
    cap: &CallerScopeCap,
    mut req: CaptureLearningInput,
) -> Result<CaptureLearningOutcome, ControlPlaneError> {
    guard_fields_mut(store, &mut [&mut req.summary, &mut req.details, &mut req.why_reusable])?;
    let (ws_id, source_slug, target_scope) = resolve_learning_workstream(
        store,
        facts,
        cap,
        req.workstream_id.as_deref(),
        req.scope_id.as_deref(),
    )?;
    let id = format!("lrn_{}", new_ulid());
    let learning_type = if req.learning_type.trim().is_empty() {
        "observation".to_string()
    } else {
        req.learning_type
    };
    let op = MonotonicOp::LearningCapture {
        id: id.clone(),
        external_dl_id: None,
        timestamp: now_utc_rfc3339(),
        source_workstream_id: ws_id.clone(),
        source_slug,
        source_sections: String::new(),
        learning_type,
        pattern_key: req.pattern_key,
        summary: req.summary,
        details: req.details,
        why_reusable: req.why_reusable,
        suggested_targets: req.suggested_targets,
        related_files: req.related_files,
        see_also: String::new(),
        status: "inbox".into(),
        promoted_memory_ids: Vec::new(),
    };
    store
        .append_monotonic_ops(facts.actor.clone(), Some(&target_scope), vec![op])
        .map_err(|e| ControlPlaneError::from_commit_error(e, serde_json::Value::Null))?;
    Ok(CaptureLearningOutcome {
        id,
        status: "inbox".into(),
        workstream_id: ws_id,
    })
}

pub fn capture_learning(
    store: &Store,
    facts: &RequestFacts,
    req: CaptureLearningInput,
) -> Result<CaptureLearningOutcome, ControlPlaneError> {
    let cap = CallerScopeCap::derive(store, facts, ScopePreset::ScopedAction, None)?;
    capture_learning_with_cap(store, facts, &cap, req)
}

fn authorize_learning_status_targets(
    store: &Store,
    auth_cap: &CallerReadCap,
    existing: Option<&LearningRecord>,
    promoted_memory_ids: &[String],
) -> anyhow::Result<Result<(), ControlPlaneError>> {
    if let Some(rec) = existing {
        if let Err(err) = auth_cap.ensure_entity_in_scope(store, "learning", &rec.id, &rec.scope_id) {
            return Ok(Err(err));
        }
    }
    for mem_ref in promoted_memory_ids {
        if let Some(mem) = store.get_memory(mem_ref)? {
            if let Err(err) = auth_cap.ensure_entity_in_scope(store, "memory", &mem.key, &mem.scope_id) {
                return Ok(Err(err));
            }
        }
    }
    Ok(Ok(()))
}

pub fn update_learning_status_with_cap(
    store: &Store,
    facts: &RequestFacts,
    auth_cap: &CallerReadCap,
    id: &str,
    req: UpdateLearningStatusInput,
) -> Result<UpdateLearningStatusOutcome, ControlPlaneError> {
    let explicit_rev = facts
        .resolve_precondition(req.expected_revision.as_deref())?
        .to_optional_revision();
    let committed = commit_with_implicit_cas(explicit_rev.as_deref(), |exp| {
        let existing = store.get_learning(id)?;
        if let Err(err) = authorize_learning_status_targets(
            store,
            auth_cap,
            existing.as_ref(),
            &req.promoted_memory_ids,
        )? {
            return Ok(Err(err));
        }
        let canon = existing
            .as_ref()
            .map(|r| r.id.clone())
            .unwrap_or_else(|| id.to_string());
        let expected_state = exp.map(ToString::to_string).unwrap_or_else(|| {
            existing
                .as_ref()
                .map(|r| compute_learning_state_token(&r.status, &r.promoted_memory_ids))
                .unwrap_or_default()
        });
        let next_promoted = match existing.as_ref() {
            Some(rec) => {
                merge_promoted_memory_ids(&rec.promoted_memory_ids, &req.promoted_memory_ids)
            }
            None => req.promoted_memory_ids.clone(),
        };
        let op = make_learning_status_op(canon.clone(), req.status.clone(), next_promoted);
        let chk = RevisionCheck {
            target: RevisionTarget::LearningState(canon.clone()),
            expected_revision: expected_state,
        };
        let outcome = store.commit_ops_checked_with_outcome(
            facts.actor.clone(),
            None,
            vec![op],
            &chk,
        )?;
        let lrn_out = outcome.learning_outcomes.last();
        let committed_id = lrn_out.map(|o| o.canonical_id.clone()).unwrap_or(canon);
        let committed_status = lrn_out
            .map(|o| o.status.clone())
            .unwrap_or_else(|| req.status.clone());
        let changed = lrn_out.is_some_and(|o| o.changed);
        Ok(Ok((committed_id, committed_status, changed)))
    });
    let (canonical_id, effective_status, changed) = match committed {
        Ok(Ok(v)) => v,
        Ok(Err(err)) => return Err(err),
        Err(e) => {
            let current = store
                .get_learning(id)
                .ok()
                .flatten()
                .filter(|l| auth_cap.matches(&store.resolve_canonical_scope(&l.scope_id)));
            return Err(ControlPlaneError::from_revision_or_internal(e, json!(current)));
        }
    };
    Ok(UpdateLearningStatusOutcome {
        id: canonical_id,
        status: effective_status,
        changed,
    })
}

pub fn update_learning_status(
    store: &Store,
    facts: &RequestFacts,
    id: &str,
    req: UpdateLearningStatusInput,
) -> Result<UpdateLearningStatusOutcome, ControlPlaneError> {
    let cap = CallerScopeCap::derive(store, facts, ScopePreset::ScopedAction, None)?;
    let auth_cap = cap.effective_authority_cap(store)?;
    update_learning_status_with_cap(store, facts, &auth_cap, id, req)
}

pub fn parse_archive_before_cutoff(
    raw: &str,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<String, String> {
    let s = raw.trim();
    if let Some(days) = s
        .strip_suffix(['d', 'D'])
        .and_then(|d| d.parse::<i64>().ok())
        .filter(|&d| d > 0)
    {
        let cutoff = kernel_core::models::checked_sub_days_utc(now, days).ok_or_else(|| {
            format!(
                "invalid --before value '{}': relative day offset {} is out of range",
                s, days
            )
        })?;
        return Ok(cutoff.to_rfc3339_opts(chrono::SecondsFormat::Millis, true));
    }
    if let Ok(date) = chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d") {
        return Ok(format!("{}T00:00:00.000Z", date.format("%Y-%m-%d")));
    }
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(s) {
        return Ok(dt
            .with_timezone(&chrono::Utc)
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true));
    }
    Err(format!(
        "invalid --before value '{}': expected YYYY-MM-DD, RFC3339 timestamp, or positive relative days like 30d",
        s
    ))
}

fn validate_archive_batch_cutoff(
    req: &ArchiveLearningsBatchInput,
) -> Result<Option<String>, ControlPlaneError> {
    let has_ids = req.ids.iter().any(|s| !s.trim().is_empty());
    let has_filter = req
        .learning_type
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty())
        || req.before.as_deref().is_some_and(|s| !s.trim().is_empty())
        || req
            .dl_prefix
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());
    if !has_ids && !has_filter {
        return Err(ControlPlaneError::BadRequest(
            "provide explicit ids or at least one filter (learning_type, before, dl_prefix)".into(),
        ));
    }
    match req.before.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => parse_archive_before_cutoff(raw, chrono::Utc::now())
            .map(Some)
            .map_err(ControlPlaneError::BadRequest),
        None => Ok(None),
    }
}

pub fn archive_learnings_batch_with_cap(
    store: &Store,
    facts: &RequestFacts,
    cap: &CallerScopeCap,
    req: ArchiveLearningsBatchInput,
) -> Result<ArchiveLearningsBatchOutcome, ControlPlaneError> {
    let before_ts = validate_archive_batch_cutoff(&req)?;
    let eff_cap = cap.monotonic_mutation_read_cap(store, true)?;
    let scope_filter = eff_cap.filter();
    if req.dry_run {
        let matched = store
            .select_learnings_for_archive(
                &req.ids,
                req.learning_type.as_deref(),
                before_ts.as_deref(),
                req.dl_prefix.as_deref(),
                req.status.as_deref(),
                &scope_filter,
            )
            .map_err(|e| ControlPlaneError::from_commit_error(e, serde_json::Value::Null))?;
        return Ok(ArchiveLearningsBatchOutcome::DryRun {
            matched,
            before_cutoff: before_ts,
        });
    }
    let (matched_count, archived_ids) = commit_with_implicit_cas(None, |_| {
        let matched = store.select_learnings_for_archive(
            &req.ids,
            req.learning_type.as_deref(),
            before_ts.as_deref(),
            req.dl_prefix.as_deref(),
            req.status.as_deref(),
            &scope_filter,
        )?;
        let selected_count = matched.len();
        let mut ops = Vec::with_capacity(selected_count);
        let mut rev_checks = Vec::with_capacity(selected_count);
        for rec in matched {
            rev_checks.push(learning_state_check(&rec));
            ops.push(make_learning_status_op(
                rec.id,
                "archived".into(),
                rec.promoted_memory_ids,
            ));
        }
        if ops.is_empty() {
            return Ok((0, Vec::new()));
        }
        let outcome = store.commit_ops_checked_many_with_outcome(
            facts.actor.clone(),
            None,
            ops,
            &rev_checks,
        )?;
        let committed_ids: Vec<String> = outcome
            .learning_outcomes
            .into_iter()
            .filter(|o| o.row_updated && o.status == "archived")
            .map(|o| o.canonical_id)
            .collect();
        Ok((selected_count, committed_ids))
    })
    .map_err(|e| ControlPlaneError::from_commit_error(e, serde_json::Value::Null))?;
    Ok(ArchiveLearningsBatchOutcome::Archived {
        matched_count,
        archived_ids,
        before_cutoff: before_ts,
    })
}

pub fn archive_learnings_batch(
    store: &Store,
    facts: &RequestFacts,
    req: ArchiveLearningsBatchInput,
) -> Result<ArchiveLearningsBatchOutcome, ControlPlaneError> {
    let cap = CallerScopeCap::derive(store, facts, ScopePreset::CollectionRead, req.scope.as_deref())?;
    archive_learnings_batch_with_cap(store, facts, &cap, req)
}
