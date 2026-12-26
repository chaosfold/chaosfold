import type {
  EvalCaseRecord,
  LearningRecord,
  RecallTraceRecord,
  ReflectionProposal,
} from '../../types';

export function makeLearning(overrides: Partial<LearningRecord> = {}): LearningRecord {
  return {
    id: 'learn_1',
    scope_id: 'scope_default',
    external_dl_id: 'DL-20260116-001',
    timestamp: '2026-01-16T12:00:00Z',
    source_workstream_id: null,
    source_slug: 'telemetry-sync',
    source_sections: 'Summary',
    learning_type: 'workflow',
    pattern_key: 'telemetry.data.source',
    summary: 'Use MetricsApi as primary source for EU spans',
    details: 'MetricsApi fetch_spans avoids stale LegacyLog archives.',
    why_reusable: 'Applies to all EU telemetry backfills.',
    suggested_targets: ['telemetry.span.data'],
    related_files: ['src/loader.py'],
    see_also: '',
    status: 'inbox',
    promoted_memory_ids: [],
    ...overrides,
  };
}

export function makeEval(overrides: Partial<EvalCaseRecord> = {}): EvalCaseRecord {
  return {
    id: 'eval_1',
    scope_id: 'scope_default',
    case_id: 'CASE-001',
    suite: 'memory-behavior',
    case_type: 'behavior',
    status: 'active',
    description: 'EU telemetry source rule',
    question: 'Which source should be used for EU 1m spans?',
    active_answer_id: 'ans_1',
    current_answer: {
      reference_answer: 'Use MetricsApi fetch_spans as the primary source for EU services.',
      required_facts: ['MetricsApi is primary for EU'],
      forbidden_facts: ['Use LegacyLog for EU/US by default'],
    },
    answer_history: [],
    evidence: {
      source_memory_ids: ['telemetry.span.data'],
    },
    diagnostics: {},
    tags: ['telemetry', 'data'],
    updated_at: '2026-01-16T12:00:00Z',
    ...overrides,
  };
}

export function makeProposal(overrides: Partial<ReflectionProposal> = {}): ReflectionProposal {
  return {
    id: 'prop_1',
    scope_id: 'scope_default',
    kind: 'add_alias',
    status: 'pending',
    title: 'Add alias for metrics series rule',
    rationale: 'Recall trace missed query three times.',
    target_memory_key: 'analytics.series.data',
    payload: { add_aliases: ['metrics-series'] },
    source_trace_ids: ['tr_100'],
    source_learning_ids: ['DL-20260116-001'],
    created_at: '2026-01-16T12:00:00Z',
    resolved_at: null,
    ...overrides,
  };
}

export function makeTrace(overrides: Partial<RecallTraceRecord> = {}): RecallTraceRecord {
  return {
    trace_id: 'tr_1',
    session_id: 'sess_1',
    question: 'How to fetch EU 1m spans?',
    steps: [{ op: 'navigate', start: 'init', hits: 2 }],
    outcome: 'helpful',
    notes: 'Resolved on first hop.',
    missing_target: '',
    created_at: '2026-01-16T11:00:00Z',
    updated_at: '2026-01-16T12:00:00Z',
    ...overrides,
  };
}
