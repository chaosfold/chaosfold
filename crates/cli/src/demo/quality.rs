use anyhow::Result;
use kernel_core::ops::OpPayload;
use serde_json::json;

use super::clock::DemoClock;
use super::fixtures::{
    parse_fixture, EvalSpec, LearningSpec, RecallTraceSpec, ReflectionSpec, EVALS_JSON,
    LEARNINGS_JSON, RECALL_TRACES_JSON, REFLECTIONS_JSON,
};

fn build_learning_op(spec: LearningSpec, clock: &DemoClock) -> OpPayload {
    OpPayload::LearningCapture {
        id: spec.id,
        external_dl_id: None,
        timestamp: clock.ts(spec.day_offset).to_string(),
        source_workstream_id: spec.source_workstream_id,
        source_slug: spec.source_slug,
        source_sections: spec.source_sections,
        learning_type: spec.learning_type,
        pattern_key: spec.pattern_key,
        summary: spec.summary,
        details: spec.details,
        why_reusable: spec.why_reusable,
        suggested_targets: spec.suggested_targets,
        related_files: spec.related_files,
        see_also: spec.see_also,
        status: spec.status,
        promoted_memory_ids: spec.promoted_memory_ids,
    }
}

fn build_reflection_op(spec: ReflectionSpec, clock: &DemoClock) -> OpPayload {
    OpPayload::ReflectionProposalUpsert {
        id: spec.id,
        kind: spec.kind,
        status: spec.status,
        title: spec.title,
        rationale: spec.rationale,
        target_memory_key: spec.target_memory_key,
        payload: spec.payload,
        source_trace_ids: spec.source_trace_ids,
        source_learning_ids: spec.source_learning_ids,
        source_turn_refs: vec![],
        dream_run_id: None,
        timestamp: clock.ts(spec.day_offset).to_string(),
    }
}

fn build_recall_trace_op(spec: RecallTraceSpec, clock: &DemoClock) -> OpPayload {
    OpPayload::RecallTraceUpsert {
        trace_id: spec.trace_id,
        session_id: spec.session_id,
        question: spec.question,
        step: spec.step,
        outcome: spec.outcome,
        notes: spec.notes,
        missing_target: None,
        timestamp: clock.ts(spec.day_offset).to_string(),
    }
}

fn push_eval_ops(ops: &mut Vec<OpPayload>, spec: EvalSpec, clock: &DemoClock) {
    let case_id = spec.case_id;
    let run = spec.run;
    ops.push(OpPayload::EvalCaseUpsert {
        id: spec.id,
        case_id: case_id.clone(),
        suite: spec.suite,
        case_type: spec.case_type,
        status: spec.status,
        description: spec.description,
        question: spec.question,
        active_answer_id: spec.active_answer_id,
        current_answer: spec.current_answer,
        answer_history: json!([]),
        evidence: spec.evidence,
        diagnostics: spec.diagnostics,
        tags: spec.tags,
        timestamp: clock.ts(spec.day_offset).to_string(),
    });
    ops.push(OpPayload::EvalRunAppend {
        run_id: run.run_id,
        case_id,
        verdict: run.verdict,
        trace_id: run.trace_id,
        summary: run.summary,
        ran_at: clock.ts(run.day_offset).to_string(),
    });
}

pub(crate) fn push_quality_ops(
    ops: &mut Vec<OpPayload>,
    clock: &DemoClock,
) -> Result<(usize, usize, usize)> {
    let learnings: Vec<LearningSpec> = parse_fixture(LEARNINGS_JSON)?;
    let reflections: Vec<ReflectionSpec> = parse_fixture(REFLECTIONS_JSON)?;
    let traces: Vec<RecallTraceSpec> = parse_fixture(RECALL_TRACES_JSON)?;
    let evals: Vec<EvalSpec> = parse_fixture(EVALS_JSON)?;

    let learnings_count = learnings.len();
    let reflections_count = reflections.len();
    let evals_count = evals.len();

    ops.extend(learnings.into_iter().map(|s| build_learning_op(s, clock)));
    ops.extend(
        reflections
            .into_iter()
            .map(|s| build_reflection_op(s, clock)),
    );
    ops.extend(traces.into_iter().map(|s| build_recall_trace_op(s, clock)));
    for eval_spec in evals {
        push_eval_ops(ops, eval_spec, clock);
    }
    Ok((learnings_count, reflections_count, evals_count))
}
