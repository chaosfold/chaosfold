//! Sole application-layer `OpPayload::DailyNoteUpsert` factory and Daily Note write service.

use super::dto::{UpsertDailyNoteInput, UpsertDailyNoteOutcome};
use crate::common::{
    commit_with_implicit_cas, guard_fields_mut, guard_vec_mut, resolve_read_scope,
    ControlPlaneError, RequestFacts,
};
use chrono::Utc;
use kernel_core::models::{now_utc_rfc3339, DailyNote};
use kernel_core::ops::OpPayload;
use kernel_store::daily::{default_local_tz_offset_minutes, resolve_date_spec};
use kernel_store::{RevisionCheck, RevisionTarget, Store};
use serde_json::json;

fn build_daily_note_upsert_op(
    store: &Store,
    existing: Option<&DailyNote>,
    date: &str,
    req: &UpsertDailyNoteInput,
) -> Result<OpPayload, ControlPlaneError> {
    let mut headline = req
        .headline
        .clone()
        .unwrap_or_else(|| existing.map(|n| n.headline.clone()).unwrap_or_default());
    let mut summary = req
        .summary
        .clone()
        .unwrap_or_else(|| existing.map(|n| n.summary.clone()).unwrap_or_default());
    let mut user_notes = req
        .user_notes
        .clone()
        .unwrap_or_else(|| existing.map(|n| n.user_notes.clone()).unwrap_or_default());
    let mut highlights = req
        .highlights
        .clone()
        .unwrap_or_else(|| existing.map(|n| n.highlights.clone()).unwrap_or_default());
    let mut tags = req
        .tags
        .clone()
        .unwrap_or_else(|| existing.map(|n| n.tags.clone()).unwrap_or_default());

    guard_fields_mut(store, &mut [&mut headline, &mut summary, &mut user_notes])?;
    guard_vec_mut(store, &mut highlights)?;
    guard_vec_mut(store, &mut tags)?;

    Ok(OpPayload::DailyNoteUpsert {
        date: date.to_string(),
        headline,
        summary,
        user_notes,
        highlights,
        tags,
        timestamp: now_utc_rfc3339(),
    })
}

fn resolve_daily_note_write_scope(
    from_date: &str,
    existing: Option<&DailyNote>,
    requested_scope: Option<&str>,
    active_scope: &str,
) -> Result<String, ControlPlaneError> {
    match existing {
        Some(cur) => {
            if let Some(req_scope) = requested_scope {
                if req_scope != cur.scope_id {
                    return Err(ControlPlaneError::BadRequest(format!(
                        "daily note for '{}' already belongs to scope '{}' and cannot be reassigned to '{}'; omit scope_id to update the space-global daily note",
                        from_date, cur.scope_id, req_scope
                    )));
                }
            }
            Ok(cur.scope_id.clone())
        }
        None => Ok(requested_scope.unwrap_or(active_scope).to_string()),
    }
}

fn resolve_single_daily_date(
    date_spec: &str,
    tz_offset_opt: Option<i32>,
) -> Result<String, ControlPlaneError> {
    let tz_offset = tz_offset_opt.unwrap_or_else(default_local_tz_offset_minutes);
    let (from_date, to_date) = resolve_date_spec(date_spec, tz_offset, Utc::now())
        .map_err(|e| ControlPlaneError::BadRequest(e.to_string()))?;
    if from_date != to_date {
        return Err(ControlPlaneError::BadRequest(
            "daily note must target a single calendar date (e.g. YYYY-MM-DD, today, yesterday)"
                .into(),
        ));
    }
    Ok(from_date)
}

pub fn upsert_daily_note(
    store: &Store,
    facts: &RequestFacts,
    date_spec: &str,
    req: UpsertDailyNoteInput,
) -> Result<UpsertDailyNoteOutcome, ControlPlaneError> {
    let from_date = resolve_single_daily_date(date_spec, req.tz_offset)?;

    let expected_rev = facts
        .if_match_revision
        .as_deref()
        .or(req.expected_revision.as_deref());
    let (active_scope, _) = resolve_read_scope(store, facts, None, false);
    let requested_scope = req
        .scope_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| store.resolve_canonical_scope(s));

    let mut early_err: Option<ControlPlaneError> = None;
    let commit_res = commit_with_implicit_cas(expected_rev, |exp| {
        let existing = store.get_daily_note(&from_date)?;
        let write_scope = match resolve_daily_note_write_scope(
            &from_date,
            existing.as_ref(),
            requested_scope.as_deref(),
            &active_scope,
        ) {
            Ok(scope) => scope,
            Err(err) => {
                early_err = Some(err);
                return Ok(None);
            }
        };
        let expected_revision = exp
            .map(ToString::to_string)
            .unwrap_or_else(|| existing.as_ref().map(|n| n.revision.clone()).unwrap_or_default());
        let op = match build_daily_note_upsert_op(store, existing.as_ref(), &from_date, &req) {
            Ok(op) => op,
            Err(err) => {
                early_err = Some(err);
                return Ok(None);
            }
        };
        let rev_check = RevisionCheck {
            target: RevisionTarget::DailyNote(from_date.clone()),
            expected_revision,
        };
        let outcome = store.commit_ops_checked_with_outcome(
            facts.actor.clone(),
            Some(&write_scope),
            vec![op],
            Some(&rev_check),
        )?;
        Ok(outcome.daily_notes.get(&from_date).cloned())
    });
    if let Some(err) = early_err {
        return Err(err);
    }
    let note = commit_res.map_err(|e| {
        ControlPlaneError::from_revision_or_internal(
            e,
            json!(store.get_daily_note(&from_date).ok().flatten()),
        )
    })?;
    Ok(UpsertDailyNoteOutcome {
        date: from_date,
        note,
    })
}
