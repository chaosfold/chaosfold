use crate::config::RedactMode;
use crate::error::CoreError;
use crate::ops::OpPayload;
use crate::redact::SecretGuard;
use serde_json::Value;

fn guard_str(slot: &mut String, guard: &SecretGuard, mode: &RedactMode) -> Result<(), CoreError> {
    if !slot.is_empty() {
        *slot = guard.apply(slot, mode)?;
    }
    Ok(())
}

fn guard_opt_str(
    slot: &mut Option<String>,
    guard: &SecretGuard,
    mode: &RedactMode,
) -> Result<(), CoreError> {
    if let Some(val) = slot.as_mut() {
        guard_str(val, guard, mode)?;
    }
    Ok(())
}

pub fn guard_json_value(
    val: &mut Value,
    guard: &SecretGuard,
    mode: &RedactMode,
) -> Result<(), CoreError> {
    match val {
        Value::String(s) => guard_str(s, guard, mode),
        Value::Array(arr) => {
            for item in arr.iter_mut() {
                guard_json_value(item, guard, mode)?;
            }
            Ok(())
        }
        Value::Object(map) => {
            let mut rebuilt = serde_json::Map::with_capacity(map.len());
            for (k, v) in map.iter() {
                let mut nk = k.clone();
                let mut nv = v.clone();
                guard_str(&mut nk, guard, mode)?;
                guard_json_value(&mut nv, guard, mode)?;
                if rebuilt.insert(nk.clone(), nv).is_some() {
                    return Err(CoreError::Validation(format!(
                        "redacted JSON object key collision on '{}'",
                        nk
                    )));
                }
            }
            *map = rebuilt;
            Ok(())
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => Ok(()),
    }
}

fn guard_fields(
    strs: &mut [&mut String],
    vecs: &mut [&mut [String]],
    jsons: &mut [&mut Value],
    guard: &SecretGuard,
    mode: &RedactMode,
) -> Result<(), CoreError> {
    for slot in strs.iter_mut() {
        guard_str(slot, guard, mode)?;
    }
    for slice in vecs.iter_mut() {
        for item in slice.iter_mut() {
            guard_str(item, guard, mode)?;
        }
    }
    for val in jsons.iter_mut() {
        guard_json_value(val, guard, mode)?;
    }
    Ok(())
}

/// Exhaustive local-only & presigned-URL stripping before `OpPayload` enters WAL/SQLite/Sync.
/// Never include `_ =>` OR `..` field wildcards here so EVERY new variant AND field
/// must be explicitly classified at compile time.
fn strip_local_only_op_fields(payload: &mut OpPayload) {
    match payload {
        OpPayload::TodoUpsert {
            id: _, workstream_id: _, title: _, description: _, status: _, priority: _, due_at: _,
            source: _, blocker_reason: _, tags: _, attachments, timestamp: _,
        } => {
            for att in attachments.iter_mut() {
                att.local_path.clear();
            }
        }
        OpPayload::AssetUpsert {
            id: _, uri: _, title: _, description: _, kind: _, storage_mode: _, source_url,
            mount_name: _, remote_prefix, local_blob_sha256: _, mime_type: _, byte_size: _,
            object_count: _, etag: _, schema: _, descriptor: _, current_version: _, tags: _,
            derived_from: _, provenance, verification_status: _, timestamp: _,
        } => {
            *source_url = crate::url_parser::strip_presigned_url_query(source_url);
            *remote_prefix = crate::url_parser::strip_presigned_url_query(remote_prefix);
            if let Some(s) = provenance
                .as_object()
                .and_then(|m| m.get("source_url"))
                .and_then(Value::as_str)
            {
                let clean = crate::url_parser::strip_presigned_url_query(s);
                provenance["source_url"] = Value::String(clean);
            }
        }
        OpPayload::WorkstreamUpsert { id: _, slug: _, title: _, status: _, goal: _, current_state: _, cautions: _, decisions: _, blockers: _, open_questions: _, next_steps: _, touched_files: _, provenance: _, repo_refs: _, canvas_layout: _, timestamp: _ }
        | OpPayload::WorkstreamAddRef { ref_id: _, workstream_id: _, name: _, description: _, kind: _, content_md: _, metadata: _, timestamp: _ }
        | OpPayload::MemoryUpsert { id: _, key: _, name: _, title: _, layer: _, status: _, is_init: _, freshness_profile: _, description: _, body: _, base_op_id: _, causality: _, pattern_key: _, component: _, kind: _, stage: _, actionability: _, recurrence_count: _, last_updated_at: _, last_confirmed_at: _, verification_status: _, provenance: _ }
        | OpPayload::MemorySetAdd { memory_id: _, field: _, value: _ }
        | OpPayload::MemorySetRemove { memory_id: _, field: _, value: _ }
        | OpPayload::LearningCapture { id: _, external_dl_id: _, timestamp: _, source_workstream_id: _, source_slug: _, source_sections: _, learning_type: _, pattern_key: _, summary: _, details: _, why_reusable: _, suggested_targets: _, related_files: _, see_also: _, status: _, promoted_memory_ids: _ }
        | OpPayload::TimelineAppend { id: _, timestamp: _, workstream_id: _, todo_id: _, kind: _, summary: _, details: _, files: _, commit_sha: _, metadata: _ }
        | OpPayload::RecipeUpsert { id: _, uri: _, title: _, description: _, tier: _, version: _, body: _, input_assets: _, output_asset: _, assertions: _, provenance: _, verification_status: _, timestamp: _ }
        | OpPayload::EvalCaseUpsert { id: _, case_id: _, suite: _, case_type: _, status: _, description: _, question: _, active_answer_id: _, current_answer: _, answer_history: _, evidence: _, diagnostics: _, tags: _, timestamp: _ }
        | OpPayload::EvalRunAppend { run_id: _, case_id: _, verdict: _, trace_id: _, summary: _, ran_at: _ }
        | OpPayload::ReflectionProposalUpsert { id: _, kind: _, status: _, title: _, rationale: _, target_memory_key: _, payload: _, source_trace_ids: _, source_learning_ids: _, source_turn_refs: _, dream_run_id: _, timestamp: _ }
        | OpPayload::DreamRunUpsert { run_id: _, mode: _, status: _, executor: _, lease_expires_at: _, sessions_covered: _, session_watermarks: _, turns_scanned: _, proposals_created: _, notes: _, started_at: _, completed_at: _ }
        | OpPayload::DailyNoteUpsert { date: _, headline: _, summary: _, user_notes: _, highlights: _, tags: _, timestamp: _ }
        | OpPayload::RecallTraceUpsert { trace_id: _, session_id: _, question: _, step: _, outcome: _, notes: _, missing_target: _, timestamp: _ }
        | OpPayload::WorkstreamDelete { id: _, timestamp: _ }
        | OpPayload::TodoDelete { id: _, timestamp: _ }
        | OpPayload::EdgeAdd { src_id: _, kind: _, dst_id: _ }
        | OpPayload::EdgeRemove { src_id: _, kind: _, dst_id: _ }
        | OpPayload::LearningUpdateStatus { id: _, status: _, promoted_memory_ids: _ }
        | OpPayload::AssetDelete { id: _, timestamp: _ }
        | OpPayload::ReflectionProposalResolve { id: _, status: _, timestamp: _ }
        | OpPayload::TranscriptChunkRecorded { chunk_id: _, session_id: _, host: _, workstream_id: _, cwd: _, repo_root: _, blob_rel_path: _, blake3_hash: _, start_turn_index: _, end_turn_index: _, turn_count: _, user_turn_count: _, signal_count: _, user_turn_bitmap: _, signal_turn_bitmap: _, first_ts: _, last_ts: _, timestamp: _ }
        | OpPayload::TranscriptSessionPurged { session_id: _, timestamp: _ }
        | OpPayload::TranscriptRemoteObjectRecorded { session_id: _, chunk_id: _, destination_id: _, remote_key: _, blake3_hash: _, encrypted: _, state: _, key_fingerprint: _, timestamp: _ }
        | OpPayload::TranscriptRemoteObjectDeleted { destination_id: _, remote_key: _, state: _, timestamp: _ }
        | OpPayload::ScopeMerged { from_scope: _, to_scope: _, timestamp: _ } => {}
    }
}

fn guard_todo_upsert(
    title: &mut String,
    description: &mut String,
    blocker_reason: &mut String,
    tags: &mut [String],
    attachments: &mut [crate::models::TodoAttachment],
    guard: &SecretGuard,
    mode: &RedactMode,
) -> Result<(), CoreError> {
    guard_fields(&mut [title, description, blocker_reason], &mut [tags], &mut [], guard, mode)?;
    for att in attachments.iter_mut() {
        guard_str(&mut att.filename, guard, mode)?;
    }
    Ok(())
}

fn guard_asset_upsert(
    strs: &mut [&mut String],
    tags: &mut [String],
    schema: &mut Value,
    descriptor: &mut crate::models::AssetDescriptor,
    provenance: &mut Value,
    ctx: (&SecretGuard, &RedactMode),
) -> Result<(), CoreError> {
    let (guard, mode) = ctx;
    guard_fields(strs, &mut [tags], &mut [schema, provenance], guard, mode)?;
    guard_fields(
        &mut [
            &mut descriptor.when_to_use,
            &mut descriptor.not_for,
            &mut descriptor.access_recipe,
            &mut descriptor.coverage,
            &mut descriptor.virtual_path,
        ],
        &mut [&mut descriptor.aliases, &mut descriptor.entities],
        &mut [],
        guard,
        mode,
    )
}

pub fn validate_trace_token(
    label: &str,
    raw: &str,
    max_len: usize,
    allow_empty: bool,
) -> Result<String, CoreError> {
    let trimmed = raw.trim();
    if !allow_empty && trimmed.is_empty() {
        return Err(CoreError::Validation(format!("{label} must not be empty")));
    }
    if trimmed.len() > max_len {
        return Err(CoreError::Validation(format!(
            "{label} exceeds maximum length of {max_len} bytes"
        )));
    }
    if trimmed.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(CoreError::Validation(format!(
            "{label} contains disallowed control characters"
        )));
    }
    Ok(trimmed.to_string())
}

pub fn sanitize_recall_trace_str(text: &str, guard: &SecretGuard) -> Result<String, CoreError> {
    if text.is_empty() {
        return Ok(String::new());
    }
    guard.apply(text, &RedactMode::Mask)
}

pub fn sanitize_recall_trace_fields(
    question: &mut String,
    step: &mut Option<Value>,
    notes: &mut Option<String>,
    missing_target: &mut Option<String>,
    guard: &SecretGuard,
) -> Result<(), CoreError> {
    guard_recall_trace(question, step, notes, missing_target, guard)
}

fn guard_recall_trace(
    question: &mut String,
    step: &mut Option<Value>,
    notes: &mut Option<String>,
    missing_target: &mut Option<String>,
    guard: &SecretGuard,
) -> Result<(), CoreError> {
    guard_str(question, guard, &RedactMode::Mask)?;
    if let Some(step_val) = step.as_mut() {
        guard_json_value(step_val, guard, &RedactMode::Mask)?;
    }
    guard_opt_str(notes, guard, &RedactMode::Mask)?;
    guard_opt_str(missing_target, guard, &RedactMode::Mask)
}

/// Exhaustive compile-time choke-point enforcing `SecretGuard` on every locally authored
/// `OpPayload` before it can enter WAL / SQLite / Snapshot / Sync.
/// Never include `_ =>` OR `..` field wildcards here so EVERY new variant AND field
/// must be explicitly classified at compile time.
pub fn sanitize_op_payload(
    payload: &mut OpPayload,
    guard: &SecretGuard,
    mode: &RedactMode,
) -> Result<(), CoreError> {
    strip_local_only_op_fields(payload);
    if matches!(mode, RedactMode::Off) {
        if let OpPayload::RecallTraceUpsert { trace_id: _, session_id: _, question, step, outcome: _, notes, missing_target, timestamp: _ } = payload {
            return guard_recall_trace(question, step, notes, missing_target, guard);
        }
        return Ok(());
    }
    match payload {
        OpPayload::WorkstreamUpsert { id: _, slug: _, title, status: _, goal, current_state, cautions, decisions, blockers, open_questions, next_steps, touched_files, provenance, repo_refs: _, canvas_layout, timestamp: _ } => {
            guard_fields(&mut [title, goal, current_state], &mut [cautions, decisions, blockers, open_questions, next_steps, touched_files], &mut [provenance, canvas_layout], guard, mode)
        }
        OpPayload::WorkstreamAddRef { ref_id: _, workstream_id: _, name, description, kind: _, content_md, metadata, timestamp: _ } => {
            guard_fields(&mut [name, description, content_md], &mut [], &mut [metadata], guard, mode)
        }
        OpPayload::TodoUpsert { id: _, workstream_id: _, title, description, status: _, priority: _, due_at: _, source: _, blocker_reason, tags, attachments, timestamp: _ } => {
            guard_todo_upsert(title, description, blocker_reason, tags, attachments, guard, mode)
        }
        OpPayload::MemoryUpsert { id: _, key: _, name: _, title, layer: _, status: _, is_init: _, freshness_profile, description, body, base_op_id: _, causality: _, pattern_key, component, kind, stage, actionability, recurrence_count: _, last_updated_at: _, last_confirmed_at: _, verification_status: _, provenance } => {
            guard_fields(&mut [title, freshness_profile, description, body, pattern_key, component, kind, stage, actionability], &mut [], &mut [provenance], guard, mode)
        }
        OpPayload::MemorySetAdd { memory_id: _, field: _, value }
        | OpPayload::MemorySetRemove { memory_id: _, field: _, value } => guard_str(value, guard, mode),
        OpPayload::LearningCapture { id: _, external_dl_id: _, timestamp: _, source_workstream_id: _, source_slug, source_sections, learning_type: _, pattern_key, summary, details, why_reusable, suggested_targets, related_files, see_also, status: _, promoted_memory_ids: _ } => {
            guard_fields(&mut [source_slug, source_sections, pattern_key, summary, details, why_reusable, see_also], &mut [suggested_targets, related_files], &mut [], guard, mode)
        }
        OpPayload::TimelineAppend { id: _, timestamp: _, workstream_id: _, todo_id: _, kind: _, summary, details, files, commit_sha: _, metadata } => {
            guard_fields(&mut [summary, details], &mut [files], &mut [metadata], guard, mode)
        }
        OpPayload::AssetUpsert { id: _, uri, title, description, kind: _, storage_mode: _, source_url, mount_name: _, remote_prefix, local_blob_sha256: _, mime_type: _, byte_size: _, object_count: _, etag: _, schema, descriptor, current_version: _, tags, derived_from: _, provenance, verification_status: _, timestamp: _ } => {
            guard_asset_upsert(&mut [uri, title, description, source_url, remote_prefix], tags, schema, descriptor, provenance, (guard, mode))
        }
        OpPayload::RecipeUpsert { id: _, uri: _, title, description, tier: _, version: _, body, input_assets: _, output_asset: _, assertions, provenance, verification_status: _, timestamp: _ } => {
            guard_fields(&mut [title, description, body], &mut [], &mut [assertions, provenance], guard, mode)
        }
        OpPayload::EvalCaseUpsert { id: _, case_id: _, suite: _, case_type: _, status: _, description, question, active_answer_id: _, current_answer, answer_history, evidence, diagnostics, tags, timestamp: _ } => {
            guard_fields(&mut [description, question], &mut [tags], &mut [current_answer, answer_history, evidence, diagnostics], guard, mode)
        }
        OpPayload::EvalRunAppend { run_id: _, case_id: _, verdict: _, trace_id: _, summary, ran_at: _ } => {
            guard_json_value(summary, guard, mode)
        }
        OpPayload::ReflectionProposalUpsert { id: _, kind: _, status: _, title, rationale, target_memory_key: _, payload: body, source_trace_ids: _, source_learning_ids: _, source_turn_refs: _, dream_run_id: _, timestamp: _ } => {
            guard_fields(&mut [title, rationale], &mut [], &mut [body], guard, mode)
        }
        OpPayload::DreamRunUpsert { run_id: _, mode: _, status: _, executor: _, lease_expires_at: _, sessions_covered: _, session_watermarks: _, turns_scanned: _, proposals_created: _, notes, started_at: _, completed_at: _ } => {
            guard_str(notes, guard, mode)
        }
        OpPayload::DailyNoteUpsert { date: _, headline, summary, user_notes, highlights, tags, timestamp: _ } => {
            guard_fields(&mut [headline, summary, user_notes], &mut [highlights, tags], &mut [], guard, mode)
        }
        OpPayload::RecallTraceUpsert { trace_id: _, session_id: _, question, step, outcome: _, notes, missing_target, timestamp: _ } => {
            guard_recall_trace(question, step, notes, missing_target, guard)
        }
        OpPayload::WorkstreamDelete { id: _, timestamp: _ }
        | OpPayload::TodoDelete { id: _, timestamp: _ }
        | OpPayload::EdgeAdd { src_id: _, kind: _, dst_id: _ }
        | OpPayload::EdgeRemove { src_id: _, kind: _, dst_id: _ }
        | OpPayload::LearningUpdateStatus { id: _, status: _, promoted_memory_ids: _ }
        | OpPayload::AssetDelete { id: _, timestamp: _ }
        | OpPayload::ReflectionProposalResolve { id: _, status: _, timestamp: _ }
        | OpPayload::TranscriptChunkRecorded { chunk_id: _, session_id: _, host: _, workstream_id: _, cwd: _, repo_root: _, blob_rel_path: _, blake3_hash: _, start_turn_index: _, end_turn_index: _, turn_count: _, user_turn_count: _, signal_count: _, user_turn_bitmap: _, signal_turn_bitmap: _, first_ts: _, last_ts: _, timestamp: _ }
        | OpPayload::TranscriptSessionPurged { session_id: _, timestamp: _ }
        | OpPayload::TranscriptRemoteObjectRecorded { session_id: _, chunk_id: _, destination_id: _, remote_key: _, blake3_hash: _, encrypted: _, state: _, key_fingerprint: _, timestamp: _ }
        | OpPayload::TranscriptRemoteObjectDeleted { destination_id: _, remote_key: _, state: _, timestamp: _ }
        | OpPayload::ScopeMerged { from_scope: _, to_scope: _, timestamp: _ } => Ok(()),
    }
}
