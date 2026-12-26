//! Sole application-layer `OpPayload::LearningUpdateStatus` factory and Learning write services.

use super::dto::{
    ArchiveLearningsBatchInput, ArchiveLearningsBatchOutcome, CaptureLearningInput,
    CaptureLearningOutcome, UpdateLearningStatusInput, UpdateLearningStatusOutcome,
};
use crate::common::{
    commit_with_implicit_cas, guard_fields_mut, resolve_effective_session_id,
    resolve_optional_workstream_id, resolve_read_scope, session_bound_workstream_id,
    ControlPlaneError, RequestFacts,
};
use kernel_core::branding::DEFAULT_SCOPE_ID;
use kernel_core::models::{new_ulid, now_utc_rfc3339};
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
        .map_err(|e| ControlPlaneError::Internal(e.to_string()))?;
    match existing {
        Some(rec) => {
            let chk = learning_state_check(&rec);
            let merged = merge_promoted_memory_ids(&rec.promoted_memory_ids, add_promoted);
            Ok((
                make_learning_status_op(rec.id, target_status.into(), merged),
                chk,
            ))
        }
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
    workstream_id: Option<&str>,
    scope_id: Option<&str>,
) -> Result<(Option<String>, String, String), ControlPlaneError> {
    let explicit_ws = resolve_optional_workstream_id(store, workstream_id)?;
    let explicit_scope = scope_id.map(str::trim).filter(|s| !s.is_empty());
    let (active_scope, _) = resolve_read_scope(store, facts, None, false);
    let (sid, explicit_sid) = resolve_effective_session_id(
        store,
        facts.header_session_id.as_deref(),
        facts.header_cwd.as_deref(),
        &active_scope,
    );
    let ws_id = if explicit_ws.is_some() {
        explicit_ws
    } else if explicit_scope == Some(DEFAULT_SCOPE_ID) {
        None
    } else {
        session_bound_workstream_id(store, &sid, explicit_sid, facts.header_cwd.as_deref())
    };
    let source_slug = ws_id
        .as_deref()
        .and_then(|id| store.get_workstream_by_id_or_slug(id).ok().flatten())
        .map(|ws| ws.slug)
        .unwrap_or_default();
    let target_scope = explicit_scope
        .map(|s| store.resolve_canonical_scope(s))
        .unwrap_or(active_scope);
    Ok((ws_id, source_slug, target_scope))
}

pub fn capture_learning(
    store: &Store,
    facts: &RequestFacts,
    mut req: CaptureLearningInput,
) -> Result<CaptureLearningOutcome, ControlPlaneError> {
    guard_fields_mut(store, &mut [&mut req.summary, &mut req.details, &mut req.why_reusable])?;
    let (ws_id, source_slug, target_scope) = resolve_learning_workstream(
        store,
        facts,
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
        .map_err(|e| ControlPlaneError::Internal(e.to_string()))?;
    Ok(CaptureLearningOutcome {
        id,
        status: "inbox".into(),
        workstream_id: ws_id,
    })
}

pub fn update_learning_status(
    store: &Store,
    facts: &RequestFacts,
    id: &str,
    req: UpdateLearningStatusInput,
) -> Result<UpdateLearningStatusOutcome, ControlPlaneError> {
    let explicit_rev = facts
        .if_match_revision
        .as_deref()
        .or(req.expected_revision.as_deref());
    let canonical_id = commit_with_implicit_cas(explicit_rev, |exp| {
        let existing = store.get_learning(id)?;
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
            Some(rec) => merge_promoted_memory_ids(&rec.promoted_memory_ids, &req.promoted_memory_ids),
            None => req.promoted_memory_ids.clone(),
        };
        let op = make_learning_status_op(canon.clone(), req.status.clone(), next_promoted);
        let chk = RevisionCheck {
            target: RevisionTarget::LearningState(canon.clone()),
            expected_revision: expected_state,
        };
        store.commit_ops_checked(facts.actor.clone(), None, vec![op], Some(&chk))?;
        Ok(canon)
    })
    .map_err(|e| {
        ControlPlaneError::from_revision_or_internal(
            e,
            json!(store.get_learning(id).ok().flatten()),
        )
    })?;
    Ok(UpdateLearningStatusOutcome {
        id: canonical_id,
        status: req.status,
    })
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
        return Ok((now - chrono::Duration::days(days))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true));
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

pub fn archive_learnings_batch(
    store: &Store,
    facts: &RequestFacts,
    req: ArchiveLearningsBatchInput,
) -> Result<ArchiveLearningsBatchOutcome, ControlPlaneError> {
    let before_ts = validate_archive_batch_cutoff(&req)?;
    let (_, scope_filter) = resolve_read_scope(store, facts, req.scope.as_deref(), true);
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
            .map_err(|e| ControlPlaneError::Internal(e.to_string()))?;
        return Ok(ArchiveLearningsBatchOutcome::DryRun {
            matched,
            before_cutoff: before_ts,
        });
    }
    let archived_ids = commit_with_implicit_cas(None, |_| {
        let matched = store.select_learnings_for_archive(
            &req.ids,
            req.learning_type.as_deref(),
            before_ts.as_deref(),
            req.dl_prefix.as_deref(),
            req.status.as_deref(),
            &scope_filter,
        )?;
        let mut ops = Vec::with_capacity(matched.len());
        let mut rev_checks = Vec::with_capacity(matched.len());
        let mut ids = Vec::with_capacity(matched.len());
        for rec in matched {
            rev_checks.push(learning_state_check(&rec));
            ids.push(rec.id.clone());
            ops.push(make_learning_status_op(
                rec.id,
                "archived".into(),
                rec.promoted_memory_ids,
            ));
        }
        if !ops.is_empty() {
            store.commit_ops_checked_many(facts.actor.clone(), None, ops, &rev_checks)?;
        }
        Ok(ids)
    })
    .map_err(|e| ControlPlaneError::Internal(e.to_string()))?;
    Ok(ArchiveLearningsBatchOutcome::Archived {
        archived_ids,
        before_cutoff: before_ts,
    })
}
