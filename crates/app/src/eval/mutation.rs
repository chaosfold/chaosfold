//! Sole application-layer `OpPayload::EvalCaseUpsert` factory and record/update service.

use crate::common::{commit_with_implicit_cas, guard_opt_mut, CallerReadCap, ControlPlaneError};
use kernel_core::models::{new_ulid, now_utc_rfc3339, EvalCaseRecord};
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_core::scope::ScopeFilter;
use kernel_store::{RevisionCheck, RevisionTarget, Store};
use serde_json::{json, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EvalUpsertMode {
    Record,
    Update,
}

#[derive(Debug, Clone)]
pub struct RecordOrUpdateEvalInput {
    pub mode: EvalUpsertMode,
    pub case_id: String,
    pub question: Option<String>,
    pub description: Option<String>,
    pub answer: Option<String>,
    pub required_facts: Option<Vec<String>>,
    pub forbidden_facts: Option<Vec<String>>,
    pub source_memory_ids: Vec<String>,
    pub clear_source_memory_ids: bool,
    pub tags: Vec<String>,
    pub clear_tags: bool,
    pub status: Option<String>,
    pub retire_status: Option<String>,
    pub retire_claims: Vec<String>,
    pub diagnostics: Option<Value>,
    pub scope: Option<String>,
    pub expected_revision: Option<String>,
}

fn extract_existing_fact_list(existing: Option<&EvalCaseRecord>, field: &str) -> Vec<String> {
    existing
        .and_then(|c| c.current_answer.get(field).and_then(Value::as_array))
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn build_eval_answer_and_history(
    existing: Option<&EvalCaseRecord>,
    retire_status: Option<String>,
    required_facts: Option<Vec<String>>,
    forbidden_facts: Option<Vec<String>>,
    retire_claims: Vec<String>,
    answer_override: Option<String>,
    now: &str,
) -> (String, Value, Value) {
    let answer_changed = answer_override.is_some()
        || required_facts.is_some()
        || forbidden_facts.is_some()
        || !retire_claims.is_empty()
        || retire_status.is_some();
    if let Some(prev) = existing {
        if !answer_changed {
            return (
                prev.active_answer_id.clone(),
                prev.current_answer.clone(),
                prev.answer_history.clone(),
            );
        }
    }
    let answer_text = answer_override
        .or_else(|| {
            existing
                .and_then(|c| c.current_answer.get("answer").and_then(Value::as_str))
                .map(ToString::to_string)
        })
        .unwrap_or_default();
    let req_facts =
        required_facts.unwrap_or_else(|| extract_existing_fact_list(existing, "required_facts"));
    let mut forbidden =
        forbidden_facts.unwrap_or_else(|| extract_existing_fact_list(existing, "forbidden_facts"));
    let mut history = existing
        .and_then(|c| c.answer_history.as_array().cloned())
        .unwrap_or_default();
    if let Some(prev) = existing {
        let mut obj = prev.current_answer.as_object().cloned().unwrap_or_default();
        obj.insert("answer_id".into(), json!(prev.active_answer_id));
        obj.insert(
            "status".into(),
            json!(retire_status.unwrap_or_else(|| "superseded".into())),
        );
        obj.insert("retired_at".into(), json!(now));
        history.push(Value::Object(obj));
    }
    for claim in retire_claims {
        if !claim.trim().is_empty() && !forbidden.contains(&claim) {
            forbidden.push(claim);
        }
    }
    let current_answer = json!({
        "answer": answer_text,
        "required_facts": req_facts,
        "forbidden_facts": forbidden,
        "updated_at": now,
    });
    (
        format!("ans_{}", new_ulid()),
        current_answer,
        Value::Array(history),
    )
}

fn resolve_eval_evidence(
    existing: Option<&EvalCaseRecord>,
    clear_source_memory_ids: bool,
    source_memory_ids: Vec<String>,
) -> Value {
    if clear_source_memory_ids || !source_memory_ids.is_empty() {
        let mut obj = existing
            .and_then(|c| c.evidence.as_object().cloned())
            .unwrap_or_default();
        let next = if clear_source_memory_ids {
            Vec::new()
        } else {
            source_memory_ids
        };
        obj.insert("source_memory_ids".into(), json!(next));
        Value::Object(obj)
    } else {
        existing
            .map(|c| c.evidence.clone())
            .unwrap_or_else(|| json!({ "source_memory_ids": [] }))
    }
}

/// Sole semantic authority constructing `OpPayload::EvalCaseUpsert` across `kernel-app`,
/// `kernel-daemon`, and offline `kernel-cli`.
fn build_eval_upsert_op(
    input: RecordOrUpdateEvalInput,
    existing: Option<&EvalCaseRecord>,
    case_id: &str,
    question: String,
    answer_override: Option<String>,
    active_scope: &str,
) -> (OpPayload, String) {
    let now = now_utc_rfc3339();
    let (active_answer_id, current_answer, answer_history) = build_eval_answer_and_history(
        existing,
        input.retire_status,
        input.required_facts,
        input.forbidden_facts,
        input.retire_claims,
        answer_override,
        &now,
    );
    let evidence = resolve_eval_evidence(
        existing,
        input.clear_source_memory_ids,
        input.source_memory_ids,
    );
    let target_scope = input
        .scope
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !kernel_core::scope::is_scope_filter_keyword(s))
        .map(ToString::to_string)
        .or_else(|| existing.map(|c| c.scope_id.clone()))
        .unwrap_or_else(|| active_scope.to_string());
    let op = OpPayload::EvalCaseUpsert {
        id: existing
            .map(|c| c.id.clone())
            .unwrap_or_else(|| format!("evc_{}", new_ulid())),
        case_id: case_id.to_string(),
        suite: existing
            .map(|c| c.suite.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "memory-behavior".into()),
        case_type: existing
            .map(|c| c.case_type.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "behavior".into()),
        status: input
            .status
            .or_else(|| existing.map(|c| c.status.clone()))
            .unwrap_or_else(|| "active".into()),
        description: input
            .description
            .or_else(|| existing.map(|c| c.description.clone()))
            .unwrap_or_default(),
        question,
        active_answer_id,
        current_answer,
        answer_history,
        evidence,
        diagnostics: input
            .diagnostics
            .or_else(|| existing.map(|c| c.diagnostics.clone()))
            .unwrap_or_else(|| json!({})),
        tags: if input.clear_tags {
            Vec::new()
        } else if !input.tags.is_empty() {
            input.tags
        } else {
            existing.map(|c| c.tags.clone()).unwrap_or_default()
        },
        timestamp: now,
    };
    (op, target_scope)
}

fn authorize_eval_source_memories(
    store: &Store,
    auth_cap: &CallerReadCap,
    source_memory_ids: &[String],
) -> anyhow::Result<Result<(), ControlPlaneError>> {
    for mem_ref in source_memory_ids {
        if let Some(mem) = store.get_memory(mem_ref)? {
            if let Err(err) = auth_cap.ensure_entity_in_scope(store, "memory", &mem.key, &mem.scope_id) {
                return Ok(Err(err));
            }
        }
    }
    Ok(Ok(()))
}

fn attempt_eval_upsert(
    store: &Store,
    actor: ActorRef,
    case_id: &str,
    mut input: RecordOrUpdateEvalInput,
    active_scope: &str,
    auth_cap: &CallerReadCap,
    explicit_rev: Option<&str>,
) -> anyhow::Result<Result<EvalCaseRecord, ControlPlaneError>> {
    let existing = store.get_eval_case(case_id)?;
    if let Some(ref ex) = existing {
        if let Err(err) = auth_cap.ensure_entity_in_scope(store, "eval case", &ex.case_id, &ex.scope_id) {
            return Ok(Err(err));
        }
    } else if input.mode == EvalUpsertMode::Update {
        return Ok(Err(ControlPlaneError::NotFound(format!(
            "eval case not found for update: {}",
            case_id
        ))));
    }
    if let Err(err) = authorize_eval_source_memories(store, auth_cap, &input.source_memory_ids)? {
        return Ok(Err(err));
    }
    let question = input
        .question
        .take()
        .or_else(|| existing.as_ref().map(|c| c.question.clone()))
        .unwrap_or_default();
    if question.trim().is_empty() {
        return Ok(Err(ControlPlaneError::BadRequest(
            "question is required".into(),
        )));
    }
    let effective_case_id = existing
        .as_ref()
        .map(|c| c.case_id.as_str())
        .unwrap_or(case_id);
    let answer_override = input.answer.take();
    // S7_12: Honor explicit `expected_revision` (e.g. `""` create-only precondition from New Eval
    // modal) so duplicate `case_id` fails closed with `409 Conflict` instead of silently superseding.
    let expected_revision = explicit_rev
        .map(ToString::to_string)
        .unwrap_or_else(|| {
            existing
                .as_ref()
                .map(kernel_store::compute_eval_case_revision)
                .unwrap_or_default()
        });
    let (op, target_scope) = build_eval_upsert_op(
        input,
        existing.as_ref(),
        effective_case_id,
        question,
        answer_override,
        active_scope,
    );
    if let Err(err) = auth_cap.ensure_entity_in_scope(
        store,
        "eval case",
        effective_case_id,
        &target_scope,
    ) {
        return Ok(Err(err));
    }
    let rev_check = RevisionCheck {
        target: RevisionTarget::EvalCase(effective_case_id.to_string()),
        expected_revision,
    };
    let mut outcome = store.commit_ops_checked_with_outcome(
        actor,
        Some(&target_scope),
        vec![op],
        &rev_check,
    )?;
    let saved = outcome.eval_cases.remove(effective_case_id).ok_or_else(|| {
        anyhow::anyhow!("eval case receipt missing after durable commit: {effective_case_id}")
    })?;
    Ok(Ok(saved))
}

pub fn record_or_update_eval_case_with_cap(
    store: &Store,
    actor: ActorRef,
    active_scope: &str,
    auth_cap: &CallerReadCap,
    mut input: RecordOrUpdateEvalInput,
) -> Result<EvalCaseRecord, ControlPlaneError> {
    let case_id = input.case_id.trim().to_string();
    if case_id.is_empty() {
        return Err(ControlPlaneError::BadRequest("case_id is required".into()));
    }
    if input.clear_tags && !input.tags.is_empty() {
        return Err(ControlPlaneError::BadRequest(
            "cannot combine clear_tags with non-empty tags".into(),
        ));
    }
    if input.clear_source_memory_ids && !input.source_memory_ids.is_empty() {
        return Err(ControlPlaneError::BadRequest(
            "cannot combine clear_source_memory_ids with non-empty source_memory_ids".into(),
        ));
    }
    guard_opt_mut(store, &mut input.question)?;
    guard_opt_mut(store, &mut input.answer)?;
    guard_opt_mut(store, &mut input.description)?;
    let explicit_rev = kernel_core::protocol::WritePrecondition::from_optional_revision(
        input.expected_revision.as_deref(),
    )
    .to_optional_revision();
    commit_with_implicit_cas(explicit_rev.as_deref(), |exp| {
        attempt_eval_upsert(
            store,
            actor.clone(),
            &case_id,
            input.clone(),
            active_scope,
            auth_cap,
            exp,
        )
    })
    .map_err(|e| {
        let current = store
            .get_eval_case(&case_id)
            .ok()
            .flatten()
            .filter(|c| auth_cap.matches(&store.resolve_canonical_scope(&c.scope_id)));
        ControlPlaneError::from_revision_or_internal(e, json!(current))
    })?
}

pub fn record_or_update_eval_case(
    store: &Store,
    actor: ActorRef,
    active_scope: &str,
    input: RecordOrUpdateEvalInput,
) -> Result<EvalCaseRecord, ControlPlaneError> {
    let all_cap = CallerReadCap::from_canonical_filter(ScopeFilter::All);
    record_or_update_eval_case_with_cap(store, actor, active_scope, &all_cap, input)
}
