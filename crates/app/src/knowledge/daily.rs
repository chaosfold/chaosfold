//! Sole application-layer `OpPayload::DailyNoteUpsert` factory and Daily Note write service.

use super::dto::{UpsertDailyNoteInput, UpsertDailyNoteOutcome};
use crate::common::{
    commit_with_implicit_cas, guard_fields_mut, guard_vec_mut, CallerReadCap, CallerScopeCap,
    ControlPlaneError, RequestFacts, ScopePreset, WriteScopeTarget,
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
    store: &Store,
    from_date: &str,
    existing: Option<&DailyNote>,
    requested_scope: Option<&str>,
    active_scope: &str,
) -> Result<String, ControlPlaneError> {
    match existing {
        Some(cur) => {
            let cur_canon = store
                .try_resolve_canonical_scope(&cur.scope_id)
                .map_err(|e| ControlPlaneError::Internal(e.to_string()))?;
            if let Some(req_scope) = requested_scope {
                if req_scope != cur_canon {
                    return Err(ControlPlaneError::BadRequest(format!(
                        "daily note for '{}' already belongs to scope '{}' and cannot be reassigned to '{}'; omit scope_id to update the space-global daily note",
                        from_date, cur_canon, req_scope
                    )));
                }
            }
            Ok(cur_canon)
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

struct DailyNoteCommitCtx<'a> {
    store: &'a Store,
    facts: &'a RequestFacts,
    auth_cap: &'a CallerReadCap,
    from_date: &'a str,
    requested_scope: Option<&'a str>,
    fallback_scope: &'a str,
    req: &'a UpsertDailyNoteInput,
}

fn try_commit_daily_note_once(
    ctx: &DailyNoteCommitCtx<'_>,
    exp: Option<&str>,
) -> anyhow::Result<Result<Option<DailyNote>, ControlPlaneError>> {
    let existing = ctx.store.get_daily_note(ctx.from_date)?;
    if let Some(cur) = existing.as_ref() {
        if let Err(err) = ctx.auth_cap.ensure_entity_in_scope(
            ctx.store,
            "daily note",
            ctx.from_date,
            &cur.scope_id,
        ) {
            return Ok(Err(err));
        }
    }
    let write_scope = match resolve_daily_note_write_scope(
        ctx.store,
        ctx.from_date,
        existing.as_ref(),
        ctx.requested_scope,
        ctx.fallback_scope,
    ) {
        Ok(scope) => scope,
        Err(err) => return Ok(Err(err)),
    };
    if let Err(err) = ctx.auth_cap.ensure_entity_in_scope(
        ctx.store,
        "daily note",
        ctx.from_date,
        &write_scope,
    ) {
        return Ok(Err(err));
    }
    let expected_revision = exp
        .map(ToString::to_string)
        .unwrap_or_else(|| existing.as_ref().map(|n| n.revision.clone()).unwrap_or_default());
    let op = match build_daily_note_upsert_op(ctx.store, existing.as_ref(), ctx.from_date, ctx.req)
    {
        Ok(op) => op,
        Err(err) => return Ok(Err(err)),
    };
    let rev_check = RevisionCheck {
        target: RevisionTarget::DailyNote(ctx.from_date.to_string()),
        expected_revision,
    };
    let outcome = ctx.store.commit_ops_checked_with_outcome(
        ctx.facts.actor.clone(),
        Some(&write_scope),
        vec![op],
        &rev_check,
    )?;
    Ok(Ok(outcome.daily_notes.get(ctx.from_date).cloned()))
}

pub fn upsert_daily_note_with_cap(
    store: &Store,
    facts: &RequestFacts,
    cap: &CallerScopeCap,
    date_spec: &str,
    req: UpsertDailyNoteInput,
) -> Result<UpsertDailyNoteOutcome, ControlPlaneError> {
    let from_date = resolve_single_daily_date(date_spec, req.tz_offset)?;
    let auth_cap = cap.ambient_read_cap(store, true)?;
    let expected_rev = facts
        .resolve_precondition(req.expected_revision.as_deref())?
        .to_optional_revision();
    let fallback_scope = cap.write_target(store, None)?.into_string();
    let requested_scope = WriteScopeTarget::try_from_optional(store, req.scope_id.as_deref())?
        .map(WriteScopeTarget::into_string);
    if let Some(req_scope) = requested_scope.as_deref() {
        auth_cap.ensure_entity_in_scope(store, "daily note", &from_date, req_scope)?;
    }
    let ctx = DailyNoteCommitCtx {
        store,
        facts,
        auth_cap: &auth_cap,
        from_date: &from_date,
        requested_scope: requested_scope.as_deref(),
        fallback_scope: &fallback_scope,
        req: &req,
    };
    let note = commit_with_implicit_cas(expected_rev.as_deref(), |exp| {
        try_commit_daily_note_once(&ctx, exp)
    })
    .map_err(|e| {
        if e.downcast_ref::<kernel_store::RevisionConflictError>().is_some() {
            match store.get_daily_note(&from_date) {
                Ok(Some(cur)) => {
                    if let Err(forb) = auth_cap.ensure_entity_in_scope(
                        store,
                        "daily note",
                        &from_date,
                        &cur.scope_id,
                    ) {
                        return forb;
                    }
                    return ControlPlaneError::from_revision_or_internal(e, json!(Some(cur)));
                }
                Ok(None) => return ControlPlaneError::from_revision_or_internal(e, json!(None::<DailyNote>)),
                Err(lookup_err) => return ControlPlaneError::Internal(lookup_err.to_string()),
            }
        }
        ControlPlaneError::from_revision_or_internal(e, serde_json::Value::Null)
    })??;
    Ok(UpsertDailyNoteOutcome {
        date: from_date,
        note,
    })
}

pub fn upsert_daily_note(
    store: &Store,
    facts: &RequestFacts,
    date_spec: &str,
    req: UpsertDailyNoteInput,
) -> Result<UpsertDailyNoteOutcome, ControlPlaneError> {
    let cap = CallerScopeCap::derive(store, facts, ScopePreset::ScopedAction, None)?;
    upsert_daily_note_with_cap(store, facts, &cap, date_spec, req)
}
