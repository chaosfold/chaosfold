//! Sole application-layer `OpPayload::EvalCaseUpsert` factory and record/update service.

use crate::common::{commit_with_implicit_cas, guard_opt_mut, ControlPlaneError};
use kernel_core::models::{new_ulid, now_utc_rfc3339, EvalCaseRecord};
use kernel_core::ops::{ActorRef, OpPayload};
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
    pub tags: Vec<String>,
    pub status: Option<String>,
    pub retire_status: Option<String>,
    pub retire_claims: Vec<String>,
    pub diagnostics: Option<Value>,
    pub scope: Option<String>,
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
    let evidence = if !input.source_memory_ids.is_empty() {
        json!({ "source_memory_ids": input.source_memory_ids })
    } else {
        existing
            .map(|c| c.evidence.clone())
            .unwrap_or_else(|| json!({ "source_memory_ids": [] }))
    };
    let target_scope = input
        .scope
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "all" && *s != "default")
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
        tags: if !input.tags.is_empty() {
            input.tags
        } else {
            existing.map(|c| c.tags.clone()).unwrap_or_default()
        },
        timestamp: now,
    };
    (op, target_scope)
}

fn attempt_eval_upsert(
    store: &Store,
    actor: ActorRef,
    case_id: &str,
    mut input: RecordOrUpdateEvalInput,
    active_scope: &str,
) -> anyhow::Result<Result<EvalCaseRecord, ControlPlaneError>> {
    let existing = store.get_eval_case(case_id)?;
    if input.mode == EvalUpsertMode::Update && existing.is_none() {
        return Ok(Err(ControlPlaneError::NotFound(format!(
            "eval case not found for update: {}",
            case_id
        ))));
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
    let expected_revision = existing
        .as_ref()
        .map(kernel_store::compute_eval_case_revision)
        .unwrap_or_default();
    let (op, target_scope) = build_eval_upsert_op(
        input,
        existing.as_ref(),
        effective_case_id,
        question,
        answer_override,
        active_scope,
    );
    let rev_check = RevisionCheck {
        target: RevisionTarget::EvalCase(effective_case_id.to_string()),
        expected_revision,
    };
    let mut outcome = store.commit_ops_checked_with_outcome(
        actor,
        Some(&target_scope),
        vec![op],
        Some(&rev_check),
    )?;
    let saved = outcome.eval_cases.remove(effective_case_id).ok_or_else(|| {
        anyhow::anyhow!("eval case receipt missing after durable commit: {effective_case_id}")
    })?;
    Ok(Ok(saved))
}

pub fn record_or_update_eval_case(
    store: &Store,
    actor: ActorRef,
    active_scope: &str,
    mut input: RecordOrUpdateEvalInput,
) -> Result<EvalCaseRecord, ControlPlaneError> {
    let case_id = input.case_id.trim().to_string();
    if case_id.is_empty() {
        return Err(ControlPlaneError::BadRequest("case_id is required".into()));
    }
    guard_opt_mut(store, &mut input.question)?;
    guard_opt_mut(store, &mut input.answer)?;
    guard_opt_mut(store, &mut input.description)?;
    commit_with_implicit_cas(None, |_| {
        attempt_eval_upsert(store, actor.clone(), &case_id, input.clone(), active_scope)
    })
    .map_err(|e| ControlPlaneError::Internal(e.to_string()))?
}
