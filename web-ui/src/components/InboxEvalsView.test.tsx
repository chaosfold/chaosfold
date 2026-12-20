import { describe, it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor, within } from '@testing-library/react';
import { InboxEvalsView } from './InboxEvalsView';
import { api } from '../lib/api';
import type {
  EvalCaseRecord,
  LearningRecord,
  RecallTraceRecord,
  ReflectionProposal,
} from '../types';

function makeLearning(overrides: Partial<LearningRecord> = {}): LearningRecord {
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

function makeEval(overrides: Partial<EvalCaseRecord> = {}): EvalCaseRecord {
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

function makeProposal(overrides: Partial<ReflectionProposal> = {}): ReflectionProposal {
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

function makeTrace(overrides: Partial<RecallTraceRecord> = {}): RecallTraceRecord {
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

describe('InboxEvalsView', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
  });

  it('renders Learning Inbox with triage actions, details toggle, filters, and pagination', async () => {
    const l1 = makeLearning();
    const l2 = makeLearning({
      id: 'learn_2',
      external_dl_id: null,
      source_slug: '',
      summary: '',
      details: '',
      why_reusable: '',
      related_files: [],
      suggested_targets: [],
      status: 'curated',
    });
    const l3 = makeLearning({
      id: 'learn_3',
      external_dl_id: 'DL-20260116-003',
      summary: 'Already promoted item',
      status: 'promoted',
      suggested_targets: [],
    });
    const l4 = makeLearning({
      id: 'learn_4',
      external_dl_id: 'DL-20260116-004',
      summary: 'Archived learning item',
      status: 'archived',
      suggested_targets: [],
    });

    const listSpy = vi
      .spyOn(api, 'listLearnings')
      .mockResolvedValueOnce({
        learnings: [l1, l2, l3, l4],
        total: 65,
        status_counts: {},
      })
      .mockResolvedValue({
        learnings: [l1, l2, l3, l4],
        total: 65,
        status_counts: { inbox: 20, curated: 15, promoted: 25, archived: 5 },
      });
    const updateStatusSpy = vi.spyOn(api, 'updateLearningStatus').mockResolvedValue({ ok: true });
    const onOpenMemory = vi.fn();

    render(<InboxEvalsView refreshTick={0} onOpenMemory={onOpenMemory} />);

    // Initial render falls back to learningsTotal when status_counts is empty
    await waitFor(() => {
      expect(screen.getByText('Use MetricsApi as primary source for EU spans')).toBeInTheDocument();
    });
    expect(screen.getByRole('button', { name: /Learning Inbox \(65\)/ })).toBeInTheDocument();
    expect(screen.getByText('learn_2')).toBeInTheDocument();
    expect(screen.getAllByText('@telemetry-sync').length).toBeGreaterThan(0);

    // Expand and collapse details on l1 (populated) and l2 (empty detail fields)
    const showButtons = screen.getAllByRole('button', { name: 'Show details' });
    fireEvent.click(showButtons[0]);
    expect(screen.getByText('MetricsApi fetch_spans avoids stale LegacyLog archives.')).toBeInTheDocument();
    expect(screen.getByText('Applies to all EU telemetry backfills.')).toBeInTheDocument();
    expect(screen.getByText('src/loader.py')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Hide details' }));
    expect(screen.queryByText('src/loader.py')).not.toBeInTheDocument();

    // Expand l2 where details, why_reusable, and related_files are empty
    fireEvent.click(screen.getAllByRole('button', { name: 'Show details' })[1]);
    expect(screen.getByRole('button', { name: 'Hide details' })).toBeInTheDocument();

    // Click suggested memory target
    fireEvent.click(screen.getByRole('button', { name: /telemetry\.span\.data/ }));
    expect(onOpenMemory).toHaveBeenCalledWith('telemetry.span.data');

    // Mark l1 as Curated (reloads with non-empty status_counts)
    const l1Card = screen.getByText('Use MetricsApi as primary source for EU spans').closest('.rounded-2xl')!;
    fireEvent.click(within(l1Card as HTMLElement).getByRole('button', { name: /Curated/ }));
    await waitFor(() => {
      expect(updateStatusSpy).toHaveBeenCalledWith('learn_1', 'curated', []);
    });

    // Archive l1 (last icon-only button in l1Card)
    const l1Buttons = within(l1Card as HTMLElement).getAllByRole('button');
    fireEvent.click(l1Buttons[l1Buttons.length - 1]);
    await waitFor(() => {
      expect(updateStatusSpy).toHaveBeenCalledWith('learn_1', 'archived', []);
    });

    // Curated card (l2) hides Curated button; Archived card (l4) hides Archive button
    const l2Card = screen.getByText('learn_2').closest('.rounded-2xl')!;
    expect(within(l2Card as HTMLElement).queryByRole('button', { name: /Curated/ })).not.toBeInTheDocument();
    const l4Card = screen.getByText('Archived learning item').closest('.rounded-2xl')!;
    // l4 has Show details, Promote to Memory, Curated — no Archive icon button
    expect(within(l4Card as HTMLElement).getAllByRole('button')).toHaveLength(3);

    // Search input updates query and resets page
    fireEvent.change(screen.getByPlaceholderText(/Search daily learnings/), {
      target: { value: 'metricsapi' },
    });
    await waitFor(() => {
      expect(listSpy).toHaveBeenLastCalledWith({
        q: 'metricsapi',
        status: 'all',
        limit: 30,
        offset: 0,
      });
    });

    // Status chip click
    fireEvent.click(screen.getByRole('button', { name: /^inbox \(20\)$/i }));
    await waitFor(() => {
      expect(listSpy).toHaveBeenLastCalledWith({
        q: 'metricsapi',
        status: 'inbox',
        limit: 30,
        offset: 0,
      });
    });

    // Pagination Next and Previous
    expect(screen.getByText('Showing 1–30 of 65')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Next' }));
    await waitFor(() => {
      expect(listSpy).toHaveBeenLastCalledWith({
        q: 'metricsapi',
        status: 'inbox',
        limit: 30,
        offset: 30,
      });
    });
    expect(screen.getByText('Showing 31–60 of 65')).toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: 'Previous' }));
    await waitFor(() => {
      expect(listSpy).toHaveBeenLastCalledWith({
        q: 'metricsapi',
        status: 'inbox',
        limit: 30,
        offset: 0,
      });
    });
  });

  it('handles Promote Learning modal prefill fallbacks, editing, guard, submission, and close controls', async () => {
    const itemA = makeLearning({
      id: 'l_a',
      external_dl_id: 'DL-A',
      suggested_targets: ['mem.from.target'],
      summary: 'Summary A',
      details: 'Details A',
      why_reusable: 'Why A',
    });
    const itemB = makeLearning({
      id: 'l_b',
      external_dl_id: 'DL-B',
      suggested_targets: [],
      pattern_key: 'pat.from.key',
      source_slug: 'slug-b',
      summary: '',
      details: '',
      why_reusable: 'Why B only',
    });
    const itemC = makeLearning({
      id: 'l_c',
      external_dl_id: null,
      suggested_targets: [],
      pattern_key: '',
      source_slug: 'slug-c',
      summary: '',
      details: '',
      why_reusable: '',
    });
    const itemD = makeLearning({
      id: 'l_d',
      external_dl_id: 'DL-D',
      suggested_targets: [],
      pattern_key: '',
      source_slug: '',
      summary: 'Summary D',
      details: '',
      why_reusable: '',
    });

    vi.spyOn(api, 'listLearnings').mockResolvedValue({
      learnings: [itemA, itemB, itemC, itemD],
      total: 4,
      status_counts: { inbox: 4 },
    });

    type UpsertRes = Awaited<ReturnType<typeof api.upsertMemory>>;
    let resolveUpsert!: (val: UpsertRes) => void;
    const upsertSpy = vi.spyOn(api, 'upsertMemory').mockImplementationOnce(
      () =>
        new Promise<UpsertRes>((res) => {
          resolveUpsert = res;
        })
    );
    const statusSpy = vi.spyOn(api, 'updateLearningStatus').mockResolvedValue({ ok: true });

    render(<InboxEvalsView refreshTick={0} onOpenMemory={vi.fn()} />);
    await waitFor(() => {
      expect(screen.getByText('Summary A')).toBeInTheDocument();
    });

    const promoteBtns = screen.getAllByRole('button', { name: /Promote to Memory/ });

    // 1. Open promote modal for itemA (uses suggested_targets[0], full body sections)
    fireEvent.click(promoteBtns[0]);
    expect(screen.getByText('Promote Learning into Memory Graph')).toBeInTheDocument();

    // Inner modal click stops propagation
    fireEvent.click(screen.getByText('Promote Learning into Memory Graph'));
    expect(screen.getByText('Promote Learning into Memory Graph')).toBeInTheDocument();

    const modal = screen.getByText('Promote Learning into Memory Graph').closest('.rounded-2xl') as HTMLElement;
    const inputs = modal.querySelectorAll('input');
    const textareas = modal.querySelectorAll('textarea');
    expect(inputs[0].value).toBe('mem.from.target');
    expect(inputs[1].value).toBe('Summary A');
    expect(textareas[0].value).toBe('Summary A');
    expect(textareas[1].value).toContain('## Summary\nSummary A');
    expect(textareas[1].value).toContain('## Details\nDetails A');
    expect(textareas[1].value).toContain('## Why Reusable\nWhy A');

    // Guard: blank key returns early without calling upsertMemory
    fireEvent.change(inputs[0], { target: { value: '   ' } });
    fireEvent.click(screen.getByRole('button', { name: /Upsert Memory & Mark Promoted/ }));
    expect(upsertSpy).not.toHaveBeenCalled();

    // Edit all 4 fields and submit (verifies pending Promoting… state)
    fireEvent.change(inputs[0], { target: { value: '  mem.custom.key  ' } });
    fireEvent.change(inputs[1], { target: { value: '  Custom Title  ' } });
    fireEvent.change(textareas[0], { target: { value: '  Custom Desc  ' } });
    fireEvent.change(textareas[1], { target: { value: '  Custom Body  ' } });
    fireEvent.click(screen.getByRole('button', { name: /Upsert Memory & Mark Promoted/ }));

    expect(screen.getByRole('button', { name: 'Promoting…' })).toBeDisabled();
    resolveUpsert({} as UpsertRes);

    await waitFor(() => {
      expect(screen.queryByText('Promote Learning into Memory Graph')).not.toBeInTheDocument();
    });
    expect(upsertSpy).toHaveBeenCalledWith('mem.custom.key', {
      title: 'Custom Title',
      description: 'Custom Desc',
      body: 'Custom Body',
      source_learning_ids: ['DL-A'],
    });
    expect(statusSpy).toHaveBeenCalledWith('l_a', 'promoted', ['mem.custom.key']);

    // 2. Open promote modal for itemB (fallback to pattern_key, external_dl_id title, why_reusable desc)
    fireEvent.click(screen.getAllByRole('button', { name: /Promote to Memory/ })[1]);
    const modalB = screen.getByText('Promote Learning into Memory Graph').closest('.rounded-2xl') as HTMLElement;
    expect(modalB.querySelectorAll('input')[0].value).toBe('pat.from.key');
    expect(modalB.querySelectorAll('input')[1].value).toBe('DL-B');
    expect(modalB.querySelectorAll('textarea')[0].value).toBe('Why B only');
    expect(modalB.querySelectorAll('textarea')[1].value).toBe('## Why Reusable\nWhy B only');

    // Close via Cancel button
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    expect(screen.queryByText('Promote Learning into Memory Graph')).not.toBeInTheDocument();

    // 3. Open promote modal for itemC (fallback to workspace.<source_slug>, 'Promoted Learning', external_dl_id null -> id)
    upsertSpy.mockResolvedValueOnce({} as Awaited<ReturnType<typeof api.upsertMemory>>);
    fireEvent.click(screen.getAllByRole('button', { name: /Promote to Memory/ })[2]);
    const modalC = screen.getByText('Promote Learning into Memory Graph').closest('.rounded-2xl') as HTMLElement;
    expect(modalC.querySelectorAll('input')[0].value).toBe('workspace.slug-c');
    expect(modalC.querySelectorAll('input')[1].value).toBe('Promoted Learning');
    fireEvent.click(screen.getByRole('button', { name: /Upsert Memory & Mark Promoted/ }));

    await waitFor(() => {
      expect(upsertSpy).toHaveBeenLastCalledWith('workspace.slug-c', {
        title: 'Promoted Learning',
        description: '',
        body: '',
        source_learning_ids: ['l_c'],
      });
    });

    // 4. Open promote modal for itemD (fallback to workspace.promoted), test X and backdrop close
    fireEvent.click(screen.getAllByRole('button', { name: /Promote to Memory/ })[3]);
    const modalD = screen.getByText('Promote Learning into Memory Graph').closest('.rounded-2xl') as HTMLElement;
    expect(modalD.querySelectorAll('input')[0].value).toBe('workspace.promoted');

    const headerRow = screen.getByText('Promote Learning into Memory Graph').parentElement!;
    fireEvent.click(within(headerRow).getByRole('button'));
    expect(screen.queryByText('Promote Learning into Memory Graph')).not.toBeInTheDocument();

    fireEvent.click(screen.getAllByRole('button', { name: /Promote to Memory/ })[3]);
    const backdrop = screen.getByText('Promote Learning into Memory Graph').closest('.fixed')!;
    fireEvent.click(backdrop);
    expect(screen.queryByText('Promote Learning into Memory Graph')).not.toBeInTheDocument();
  });

  it('handles Behavior Evals tab: empty state, search, status select, pagination, and all inspector branches', async () => {
    vi.spyOn(api, 'listLearnings').mockResolvedValue({
      learnings: [],
      total: 0,
      status_counts: {},
    });

    const eval1 = makeEval();
    const eval2 = makeEval({
      id: 'eval_2',
      case_id: 'CASE-002',
      status: 'draft',
      question: '',
      description: 'Fallback eval description',
      current_answer: {
        answer: 'Answer from legacy answer field',
        required_facts: 'invalid-non-array',
        forbidden_facts: null,
      },
      evidence: {
        source_memory_ids: 'not-an-array',
      },
      tags: [],
    });
    const eval3 = makeEval({
      id: 'eval_3',
      case_id: 'CASE-003',
      question: 'Case without answer or evidence',
      current_answer: undefined as unknown as Record<string, unknown>,
      evidence: undefined as unknown as Record<string, unknown>,
      tags: [],
    });

    const listEvalsSpy = vi
      .spyOn(api, 'listEvals')
      .mockResolvedValueOnce({ eval_cases: [], total: 0 })
      .mockResolvedValue({ eval_cases: [eval1, eval2, eval3], total: 65 });

    const onOpenMemory = vi.fn();
    const { rerender } = render(<InboxEvalsView refreshTick={0} onOpenMemory={onOpenMemory} />);

    // Header badge falls back to 750 before evals total is loaded
    expect(screen.getByRole('button', { name: /Behavior Evals \(750\)/ })).toBeInTheDocument();

    // Switch to Behavior Evals tab (first response empty)
    fireEvent.click(screen.getByRole('button', { name: /Behavior Evals/ }));
    await waitFor(() => {
      expect(screen.getByText('Select an eval case on the left.')).toBeInTheDocument();
    });

    // Trigger reload with populated evals -> auto-selects eval1
    rerender(<InboxEvalsView refreshTick={1} onOpenMemory={onOpenMemory} />);
    await waitFor(() => {
      expect(screen.getByText('Use MetricsApi fetch_spans as the primary source for EU services.')).toBeInTheDocument();
    });
    expect(screen.getByText('#telemetry')).toBeInTheDocument();
    expect(screen.getByText('Required Facts (1)')).toBeInTheDocument();
    expect(screen.getByText('MetricsApi is primary for EU')).toBeInTheDocument();
    expect(screen.getByText('Forbidden Stale / Wrong Claims (1)')).toBeInTheDocument();
    expect(screen.getByText('Use LegacyLog for EU/US by default')).toBeInTheDocument();
    expect(screen.getByRole('button', { name: /Behavior Evals \(65\)/ })).toBeInTheDocument();

    // Click provenance source memory
    fireEvent.click(screen.getByRole('button', { name: /telemetry\.span\.data/ }));
    expect(onOpenMemory).toHaveBeenCalledWith('telemetry.span.data');

    // Select eval2 (description fallback in list, ans.answer fallback, non-array facts/evidence)
    fireEvent.click(screen.getByRole('button', { name: /Fallback eval description/ }));
    expect(screen.getByText('Answer from legacy answer field')).toBeInTheDocument();
    expect(screen.queryByText(/Required Facts/)).not.toBeInTheDocument();
    expect(screen.queryByText(/Forbidden Stale/)).not.toBeInTheDocument();
    expect(screen.queryByText('Provenance Source Memories')).not.toBeInTheDocument();

    // Select eval3 (undefined current_answer & evidence -> empty refAnswer)
    fireEvent.click(screen.getByRole('button', { name: /Case without answer or evidence/ }));
    expect(screen.queryByText('Active Reference Answer')).not.toBeInTheDocument();

    // Search input, status select, Next and Prev pagination
    fireEvent.change(screen.getByPlaceholderText(/Search 65 behavior eval cases/), {
      target: { value: 'metricsapi' },
    });
    await waitFor(() => {
      expect(listEvalsSpy).toHaveBeenLastCalledWith({
        q: 'metricsapi',
        status: 'all',
        limit: 30,
        offset: 0,
      });
    });

    fireEvent.change(screen.getByRole('combobox'), { target: { value: 'active' } });
    await waitFor(() => {
      expect(listEvalsSpy).toHaveBeenLastCalledWith({
        q: 'metricsapi',
        status: 'active',
        limit: 30,
        offset: 0,
      });
    });

    fireEvent.click(screen.getByRole('button', { name: 'Next' }));
    await waitFor(() => {
      expect(listEvalsSpy).toHaveBeenLastCalledWith({
        q: 'metricsapi',
        status: 'active',
        limit: 30,
        offset: 30,
      });
    });

    fireEvent.click(screen.getByRole('button', { name: 'Prev' }));
    await waitFor(() => {
      expect(listEvalsSpy).toHaveBeenLastCalledWith({
        q: 'metricsapi',
        status: 'active',
        limit: 30,
        offset: 0,
      });
    });
  });

  it('supports Behavior Evals verdict badges, Run All, Run Case, and creating a new eval case', async () => {
    vi.spyOn(api, 'listLearnings').mockResolvedValue({
      learnings: [],
      total: 0,
      status_counts: {},
    });

    const evalPass = makeEval({ id: 'ev_pass', case_id: 'CASE-PASS', question: 'Pass question?' });
    const evalWarn = makeEval({ id: 'ev_warn', case_id: 'CASE-WARN', question: 'Warn question?' });
    const evalFail = makeEval({ id: 'ev_fail', case_id: 'CASE-FAIL', question: 'Fail question?' });
    const evalCreated = makeEval({
      id: 'ev_new',
      case_id: 'eval.api.pagination',
      question: 'Which EU telemetry source?',
    });

    vi.spyOn(api, 'listEvals').mockResolvedValue({
      eval_cases: [evalPass, evalWarn, evalFail],
      total: 3,
      latest_runs: [
        {
          run_id: 'run_1',
          case_id: 'CASE-PASS',
          scope_id: 'default',
          verdict: 'pass',
          trace_id: 'tr_1',
          summary: {},
          ran_at: '2026-01-17T10:00:00Z',
        },
        {
          run_id: 'run_2',
          case_id: 'CASE-WARN',
          scope_id: 'default',
          verdict: 'warn',
          trace_id: 'tr_2',
          summary: {},
          ran_at: '2026-01-17T10:00:00Z',
        },
        {
          run_id: 'run_3',
          case_id: 'CASE-FAIL',
          scope_id: 'default',
          verdict: 'fail',
          trace_id: 'tr_3',
          summary: {},
          ran_at: '2026-01-17T10:00:00Z',
        },
      ],
    });

    let resolveRunAll!: (report: Awaited<ReturnType<typeof api.runEvals>>) => void;
    const runEvalsSpy = vi
      .spyOn(api, 'runEvals')
      .mockImplementationOnce(
        () =>
          new Promise((res) => {
            resolveRunAll = res;
          })
      )
      .mockResolvedValueOnce({
        total: 1,
        passed: 1,
        warned: 0,
        failed: 0,
        results: [],
      });

    const recordEvalSpy = vi.spyOn(api, 'recordEval').mockResolvedValueOnce({
      ok: true,
      eval_case: evalCreated,
    });

    render(<InboxEvalsView refreshTick={0} onOpenMemory={vi.fn()} />);

    fireEvent.click(screen.getByRole('button', { name: /Behavior Evals/ }));
    await waitFor(() => {
      expect(screen.getByText('Latest Verdict: PASS')).toBeInTheDocument();
    });
    expect(screen.getByText('pass')).toBeInTheDocument();
    expect(screen.getByText('warn')).toBeInTheDocument();
    expect(screen.getByText('fail')).toBeInTheDocument();

    // Run All -> verifies Running… pending state & summary banner
    fireEvent.click(screen.getByRole('button', { name: 'Run All' }));
    expect(screen.getByRole('button', { name: 'Running…' })).toBeDisabled();
    resolveRunAll({
      total: 3,
      passed: 1,
      warned: 1,
      failed: 1,
      results: [],
    });

    await waitFor(() => {
      expect(screen.getByText(/1 pass/)).toBeInTheDocument();
    });
    expect(runEvalsSpy).toHaveBeenNthCalledWith(1, { full_suite: true });

    // Run Case on selected eval
    fireEvent.click(screen.getByRole('button', { name: 'Run Case' }));
    await waitFor(() => {
      expect(runEvalsSpy).toHaveBeenNthCalledWith(2, { case_ids: ['CASE-PASS'] });
    });

    // + New inline eval form: guard blank case_id and blank question, then submit
    fireEvent.click(screen.getByRole('button', { name: '+ New' }));
    fireEvent.click(screen.getByRole('button', { name: 'Save Eval Case' }));
    expect(recordEvalSpy).not.toHaveBeenCalled();

    fireEvent.change(screen.getByPlaceholderText(/case_id/), {
      target: { value: '  eval.api.pagination  ' },
    });
    fireEvent.click(screen.getByRole('button', { name: 'Save Eval Case' }));
    expect(recordEvalSpy).not.toHaveBeenCalled();

    fireEvent.change(screen.getByPlaceholderText('Question to verify…'), {
      target: { value: 'Which EU telemetry source?' },
    });
    fireEvent.change(screen.getByPlaceholderText('Reference answer'), {
      target: { value: 'Use MetricsApi fetch_spans' },
    });
    fireEvent.change(screen.getByPlaceholderText(/Required facts/), {
      target: { value: 'MetricsApi primary\n\nwindow_v2 normalization' },
    });
    fireEvent.change(screen.getByPlaceholderText(/Forbidden claims/), {
      target: { value: 'Use LegacyLog for EU' },
    });
    fireEvent.change(screen.getByPlaceholderText(/Source memory keys/), {
      target: { value: 'telemetry.span.data' },
    });

    fireEvent.click(screen.getByRole('button', { name: 'Save Eval Case' }));
    await waitFor(() => {
      expect(recordEvalSpy).toHaveBeenCalledWith({
        case_id: 'eval.api.pagination',
        question: 'Which EU telemetry source?',
        answer: 'Use MetricsApi fetch_spans',
        required_facts: ['MetricsApi primary', 'window_v2 normalization'],
        forbidden_facts: ['Use LegacyLog for EU'],
        source_memory_ids: ['telemetry.span.data'],
        tags: ['ui'],
      });
      expect(screen.queryByRole('button', { name: 'Save Eval Case' })).not.toBeInTheDocument();
    });
  });

  it('handles Reflections queue: empty states, scan (0 and >0), filters, apply, and reject', async () => {
    vi.spyOn(api, 'listLearnings').mockResolvedValue({
      learnings: [],
      total: 0,
      status_counts: {},
    });

    const pendingProp = makeProposal();
    const appliedProp = makeProposal({
      id: 'prop_2',
      status: 'applied',
      title: 'Applied alias update',
      rationale: '',
      target_memory_key: '',
      source_trace_ids: [],
      source_learning_ids: [],
    });
    const rejectedProp = makeProposal({
      id: 'prop_3',
      status: 'rejected',
      title: 'Rejected stale cleanup',
      rationale: '',
      target_memory_key: '',
      source_trace_ids: [],
      source_learning_ids: [],
    });

    const listRefSpy = vi
      .spyOn(api, 'listReflections')
      .mockResolvedValueOnce({ proposals: [] })
      .mockResolvedValueOnce({ proposals: [] })
      .mockResolvedValueOnce({ proposals: [] })
      .mockResolvedValue({ proposals: [pendingProp, appliedProp, rejectedProp] });

    vi.spyOn(api, 'dreamStatus').mockResolvedValue({
      undreamed_sessions: 0,
      undreamed_turns: 0,
      undreamed_signal_turns: 0,
      recommended: false,
      recommendation_reason: 'below threshold',
      active_lease: null,
      last_completed_run: null,
      recent_runs: [],
    });

    let resolveScan!: (v: { created_count: number; created: ReflectionProposal[] }) => void;
    const scanSpy = vi.spyOn(api, 'scanReflections').mockImplementationOnce(
      () =>
        new Promise((res) => {
          resolveScan = res;
        })
    );

    let resolveApply!: (v: { ok: boolean; proposal: ReflectionProposal }) => void;
    const applySpy = vi.spyOn(api, 'applyReflection').mockImplementationOnce(
      () =>
        new Promise((res) => {
          resolveApply = res;
        })
    );

    let resolveReject!: (v: { ok: boolean }) => void;
    const rejectSpy = vi.spyOn(api, 'rejectReflection').mockImplementation(
      () =>
        new Promise((res) => {
          resolveReject = res;
        })
    );

    const onOpenMemory = vi.fn();
    render(<InboxEvalsView refreshTick={0} onOpenMemory={onOpenMemory} />);

    // Switch to Reflections tab (empty pending)
    fireEvent.click(screen.getByRole('button', { name: /Reflections/ }));
    await waitFor(() => {
      expect(screen.getByText(/No pending reflection proposals yet/)).toBeInTheDocument();
    });

    // Switch filter to 'all' while still empty (covers pStatus === 'all' ternary)
    fireEvent.click(screen.getByRole('button', { name: 'all' }));
    await waitFor(() => {
      expect(listRefSpy).toHaveBeenCalledWith('all', 100);
    });
    expect(screen.getByText(/No\s+reflection proposals yet/)).toBeInTheDocument();

    // Run Scan -> created_count === 0 (checks Scanning… state)
    fireEvent.click(screen.getByRole('button', { name: /Run Reflection Scan/ }));
    expect(screen.getByRole('button', { name: /Scanning…/ })).toBeDisabled();
    resolveScan({ created_count: 0, created: [] });

    await waitFor(() => {
      expect(screen.getByText('Scan complete — no new proposals needed right now.')).toBeInTheDocument();
    });

    // Run Scan -> created_count > 0, populates pending, applied, rejected proposals
    scanSpy.mockResolvedValueOnce({ created_count: 2, created: [pendingProp] });
    fireEvent.click(screen.getByRole('button', { name: /Run Reflection Scan/ }));

    await waitFor(() => {
      expect(
        screen.getByText(/Generated 2 structured reflection proposal\(s\)/)
      ).toBeInTheDocument();
    });
    expect(screen.getByText('Add alias for metrics series rule')).toBeInTheDocument();
    expect(screen.getByText('Recall trace missed query three times.')).toBeInTheDocument();
    expect(screen.getAllByText(/"metrics-series"/)).toHaveLength(3);
    expect(screen.getByText('trace:tr_100')).toBeInTheDocument();
    expect(screen.getByText('DL-20260116-001')).toBeInTheDocument();
    expect(screen.getByText('Applied alias update')).toBeInTheDocument();
    expect(screen.getByText('Rejected stale cleanup')).toBeInTheDocument();
    // Only the pending proposal renders Approve & Apply / Reject buttons
    expect(screen.getAllByRole('button', { name: /Approve & Apply/ })).toHaveLength(1);
    expect(screen.getAllByRole('button', { name: 'Reject' })).toHaveLength(1);

    // Click target memory key
    fireEvent.click(screen.getByRole('button', { name: /analytics\.series\.data/ }));
    expect(onOpenMemory).toHaveBeenCalledWith('analytics.series.data');

    // Approve & Apply pending proposal (checks Applying… state)
    fireEvent.click(screen.getByRole('button', { name: /Approve & Apply/ }));
    expect(screen.getByRole('button', { name: /Applying…/ })).toBeDisabled();
    resolveApply({ ok: true, proposal: { ...pendingProp, status: 'applied' } });
    await waitFor(() => {
      expect(applySpy).toHaveBeenCalledWith('prop_1');
    });
    await waitFor(() => {
      expect(screen.getByRole('button', { name: /Approve & Apply/ })).not.toBeDisabled();
    });

    // Reject pending proposal
    fireEvent.click(screen.getByRole('button', { name: 'Reject' }));
    expect(screen.getByRole('button', { name: 'Reject' })).toBeDisabled();
    resolveReject({ ok: true });
    await waitFor(() => {
      expect(rejectSpy).toHaveBeenCalledWith('prop_1', false);
    });
    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Reject & Archive' })).not.toBeDisabled();
    });
    // Reject & Archive pending proposal with source learnings
    fireEvent.click(screen.getByRole('button', { name: 'Reject & Archive' }));
    resolveReject({ ok: true });
    await waitFor(() => {
      expect(rejectSpy).toHaveBeenCalledWith('prop_1', true);
    });

    // Verify applied & rejected status filter buttons trigger API calls
    fireEvent.click(screen.getByRole('button', { name: 'applied' }));
    await waitFor(() => {
      expect(listRefSpy).toHaveBeenCalledWith('applied', 100);
    });
    fireEvent.click(screen.getByRole('button', { name: 'rejected' }));
    await waitFor(() => {
      expect(listRefSpy).toHaveBeenCalledWith('rejected', 100);
    });
  });

  it('handles Recall Traces tab (empty state, all outcome styles, optional fields) and switching back to Learning Inbox', async () => {
    const listLearningsSpy = vi.spyOn(api, 'listLearnings').mockResolvedValue({
      learnings: [],
      total: 0,
      status_counts: {},
    });
    const tracesSpy = vi
      .spyOn(api, 'traces')
      .mockResolvedValueOnce({ traces: [] })
      .mockResolvedValueOnce({
        traces: [
          makeTrace({ trace_id: 'tr_helpful', outcome: 'helpful' }),
          makeTrace({
            trace_id: 'tr_missed',
            outcome: 'missed',
            question: '',
            notes: '',
            steps: [],
          }),
          makeTrace({ trace_id: 'tr_stale', outcome: 'stale', question: 'Old API?', notes: 'Outdated' }),
          makeTrace({ trace_id: 'tr_other', outcome: 'partial', question: 'Partial?', notes: '' }),
        ],
      });

    const { rerender } = render(<InboxEvalsView refreshTick={0} onOpenMemory={vi.fn()} />);

    // Switch to Recall Traces (empty)
    fireEvent.click(screen.getByRole('button', { name: /Recall Traces/ }));
    await waitFor(() => {
      expect(screen.getByText(/No recall traces logged yet/)).toBeInTheDocument();
    });

    // Refresh to load all 4 outcome types
    rerender(<InboxEvalsView refreshTick={1} onOpenMemory={vi.fn()} />);
    await waitFor(() => {
      expect(screen.getByText('tr_helpful')).toBeInTheDocument();
    });
    expect(screen.getByText('Query: How to fetch EU 1m spans?')).toBeInTheDocument();
    expect(screen.getByText('Resolved on first hop.')).toBeInTheDocument();
    expect(screen.getAllByText(/\{"op":"navigate"/)).toHaveLength(3);
    expect(screen.getByText('tr_missed')).toBeInTheDocument();
    expect(screen.getByText('tr_stale')).toBeInTheDocument();
    expect(screen.getByText('tr_other')).toBeInTheDocument();
    expect(tracesSpy).toHaveBeenCalledTimes(2);

    // Switch back to Learning Inbox tab
    fireEvent.click(screen.getByRole('button', { name: /Learning Inbox/ }));
    await waitFor(() => {
      expect(screen.getByPlaceholderText(/Search daily learnings/)).toBeInTheDocument();
    });
    expect(listLearningsSpy).toHaveBeenCalledTimes(2);
  });

  it('handles Dreaming status strip (recommended, active lease + abort, recent runs), provenance jump, and Cold Archive tab', async () => {
    vi.spyOn(api, 'listLearnings').mockResolvedValue({
      learnings: [],
      total: 0,
      status_counts: {},
    });

    const dreamProp = makeProposal({
      id: 'prop_dream',
      kind: 'supersede_memory',
      status: 'pending',
      title: 'Supersede old rule from conversation',
      dream_run_id: 'drm_run_001',
      source_turn_refs: ['ses_cold_1#2', 'ses_no_hash', 'ses_bad_num#abc'],
    });
    const pruneProp = makeProposal({
      id: 'prop_prune',
      kind: 'prune_memory',
      status: 'applied',
      title: 'Prune stale memory',
      source_turn_refs: undefined,
    });
    const wsCautionsProp = makeProposal({
      id: 'prop_ws_cautions',
      kind: 'update_ws_cautions',
      status: 'pending',
      title: 'Curate ETL Rollup Workstream Cautions',
      target_memory_key: 'ws:etl-rollup-stream',
      payload: { workstream_slug: 'etl-rollup-stream', cautions: ['Include retry backoff budget'] },
    });

    vi.spyOn(api, 'listReflections').mockResolvedValue({
      proposals: [dreamProp, pruneProp, wsCautionsProp],
    });

    const dreamRunActive = {
      run_id: 'drm_active_001',
      scope_id: 'default',
      mode: 'host_mcp',
      status: 'running',
      executor: 'antigravity',
      lease_expires_at: '2099-01-01T00:00:00Z',
      sessions_covered: ['ses_cold_1'],
      turns_scanned: 5,
      proposals_created: 0,
      notes: 'running',
      started_at: '2026-01-17T06:00:00Z',
      completed_at: null,
    };

    vi.spyOn(api, 'dreamStatus')
      .mockResolvedValueOnce({
        undreamed_sessions: 2,
        undreamed_turns: 8,
        undreamed_signal_turns: 4,
        recommended: false,
        recommendation_reason: 'in progress',
        active_lease: dreamRunActive,
        last_completed_run: null,
        recent_runs: [dreamRunActive],
      })
      .mockResolvedValue({
        undreamed_sessions: 6,
        undreamed_turns: 30,
        undreamed_signal_turns: 12,
        recommended: true,
        recommendation_reason: '6 undreamed sessions >= threshold 5',
        active_lease: null,
        last_completed_run: null,
        recent_runs: [],
      });

    let resolveAbort!: (v: { ok: boolean; run_id: string; status: string }) => void;
    const abortSpy = vi.spyOn(api, 'abortDream').mockImplementationOnce(
      () =>
        new Promise((res) => {
          resolveAbort = res;
        })
    );

    const sess1 = {
      session_id: 'ses_cold_1',
      scope_id: 'default',
      host: 'antigravity',
      cwd: '/repo/cf',
      repo_root: '/repo/cf',
      workstream_id: null,
      turn_count: 3,
      user_turn_count: 2,
      signal_count: 1,
      dreamed_up_to_turn: -1,
      first_ts: '2026-01-17T05:00:00Z',
      last_ts: '2026-01-17T05:10:00Z',
      purged: false,
    };
    const sess2 = {
      session_id: 'ses_cold_2',
      scope_id: 'default',
      host: 'codex',
      cwd: '',
      repo_root: '',
      workstream_id: null,
      turn_count: 2,
      user_turn_count: 1,
      signal_count: 0,
      dreamed_up_to_turn: 1,
      first_ts: '2026-01-17T04:00:00Z',
      last_ts: '2026-01-17T04:10:00Z',
      purged: false,
    };

    const turns1 = [
      {
        turn_id: 'trn_1',
        session_id: 'ses_cold_1',
        workstream_id: null,
        host: 'antigravity',
        turn_index: 2,
        source_seq: 2,
        role: 'user',
        phase: '',
        timestamp: '2026-01-17T05:05:00Z',
        content: 'Hard rule: always maintain 100% coverage [REDACTED:openai_key]',
        tool_calls: [],
        signal_tags: ['durable_rule'],
        redacted: true,
        char_len: 35,
      },
      {
        turn_id: 'trn_2',
        session_id: 'ses_cold_1',
        workstream_id: null,
        host: 'antigravity',
        turn_index: 3,
        source_seq: 3,
        role: 'assistant',
        phase: 'final_answer',
        timestamp: '2026-01-17T05:06:00Z',
        content: 'Confirmed coverage gate.',
        tool_calls: [
          { name: 'edit_file', target: 'scripts/check-coverage.sh' },
          { name: 'run_check', target: '' },
        ],
        signal_tags: [],
        redacted: false,
        char_len: 24,
      },
    ];

    const listTranscriptsSpy = vi
      .spyOn(api, 'listTranscripts')
      .mockResolvedValueOnce({ sessions: [], total: 0 })
      .mockResolvedValue({ sessions: [sess1, sess2], total: 2 });

    const getTranscriptSpy = vi.spyOn(api, 'getTranscriptSession').mockImplementation(async (sid) => ({
      session: sid === 'ses_cold_2' ? sess2 : sess1,
      turns: turns1,
    }));

    const searchTranscriptSpy = vi.spyOn(api, 'searchTranscripts').mockResolvedValue({
      hits: [
        {
          entity_type: 'transcript_turn',
          id: 'ses_cold_1#2',
          title: '[antigravity] user #2',
          subtitle: 'ses_cold_1',
          workstream_slug: '',
          workstream_id: '',
          snippet: 'Hard rule: always maintain 100% coverage',
          score: 10,
          timestamp: '2026-01-17T05:05:00Z',
        },
      ],
    });

    let resolvePurge!: (v: {
      ok: boolean;
      session_id: string;
      removed_blobs: number;
      removed_remote_blobs: number;
      retained_other_destinations: number;
      unresolved_remote_blobs: number;
    }) => void;
    let resolveRetryPurge!: (v: {
      ok: boolean;
      session_id: string;
      removed_blobs: number;
      removed_remote_blobs: number;
      retained_other_destinations: number;
      unresolved_remote_blobs: number;
    }) => void;
    const purgeSpy = vi
      .spyOn(api, 'purgeTranscript')
      .mockImplementationOnce(
        () =>
          new Promise((res) => {
            resolvePurge = res;
          })
      )
      .mockImplementationOnce(
        () =>
          new Promise((res) => {
            resolveRetryPurge = res;
          })
      );

    const { rerender } = render(<InboxEvalsView refreshTick={0} onOpenMemory={vi.fn()} />);

    // Click the Cold Archive tab button directly once, then go back to Reflections
    fireEvent.click(screen.getByRole('button', { name: /Cold Archive/ }));
    await waitFor(() => {
      expect(screen.getByText(/No archived conversations yet/)).toBeInTheDocument();
    });

    // 1. Open Reflections tab -> sees Active Lease, recent run chip, dream_run_id, supersede/prune pills, turn refs
    fireEvent.click(screen.getByRole('button', { name: /Reflections/ }));
    await waitFor(() => {
      expect(screen.getByText('Active Lease')).toBeInTheDocument();
    });
    expect(screen.getByText(/drm_active_0/)).toBeInTheDocument();
    expect(screen.getByText('dream:drm_run_001')).toBeInTheDocument();
    expect(screen.getByText('supersede_memory')).toBeInTheDocument();
    expect(screen.getByText('prune_memory')).toBeInTheDocument();
    expect(screen.getByText('update_ws_cautions')).toBeInTheDocument();
    expect(screen.getByText('ws:etl-rollup-stream')).toBeInTheDocument();

    // Abort active lease -> transitions to Dream Recommended
    fireEvent.click(screen.getByRole('button', { name: 'Abort Active Lease' }));
    expect(screen.getByRole('button', { name: 'Aborting…' })).toBeDisabled();
    resolveAbort({ ok: true, run_id: 'drm_active_001', status: 'aborted' });
    await waitFor(() => {
      expect(abortSpy).toHaveBeenCalledWith('drm_active_001');
      expect(screen.getByText('Dream Recommended')).toBeInTheDocument();
    });

    // Click turn ref with non-numeric / no-hash first, then normal ref to jump into Cold Archive
    fireEvent.click(screen.getByRole('button', { name: /turn:ses_no_hash/ }));
    await waitFor(() => {
      expect(getTranscriptSpy).toHaveBeenCalledWith('ses_no_hash', 0, 60);
    });

    // Go back to Reflections and click ses_bad_num#abc and ses_cold_1#2
    fireEvent.click(screen.getByRole('button', { name: /Reflections/ }));
    await waitFor(() => {
      expect(screen.getByRole('button', { name: /turn:ses_bad_num#abc/ })).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: /turn:ses_bad_num#abc/ }));
    await waitFor(() => {
      expect(getTranscriptSpy).toHaveBeenCalledWith('ses_bad_num', 0, 60);
    });

    fireEvent.click(screen.getByRole('button', { name: /Reflections/ }));
    await waitFor(() => {
      expect(screen.getByRole('button', { name: /turn:ses_cold_1#2/ })).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: /turn:ses_cold_1#2/ }));
    await waitFor(() => {
      expect(getTranscriptSpy).toHaveBeenCalledWith('ses_cold_1', 0, 60);
      expect(screen.getByText('durable_rule')).toBeInTheDocument();
    });
    expect(screen.getByText('Redacted')).toBeInTheDocument();
    expect(screen.getByText('edit_file: scripts/check-coverage.sh')).toBeInTheDocument();
    expect(screen.getByText('run_check')).toBeInTheDocument();
    expect(screen.getByText('undreamed')).toBeInTheDocument();
    expect(screen.getByText('dreamed')).toBeInTheDocument();

    // Click sess2 (empty cwd -> '—' fallback)
    fireEvent.click(screen.getByRole('button', { name: /ses_cold_2/ }));
    await waitFor(() => {
      expect(screen.getByText(/— · dreamed watermark: #1/)).toBeInTheDocument();
    });

    // Host filter & Undreamed checkbox
    fireEvent.change(screen.getByLabelText('Filter host'), { target: { value: 'codex' } });
    fireEvent.click(screen.getByLabelText('Undreamed only'));
    await waitFor(() => {
      expect(listTranscriptsSpy).toHaveBeenLastCalledWith({
        host: 'codex',
        undreamed_only: true,
        limit: 50,
      });
    });

    // Opt-in cold archive search: empty query clears, non-key Enter ignored, Enter searches, click hit, Clear hits
    const searchInput = screen.getByPlaceholderText(/Opt-in cold archive search/);
    fireEvent.click(screen.getByRole('button', { name: 'Search' }));
    expect(searchTranscriptSpy).not.toHaveBeenCalled();

    fireEvent.change(searchInput, { target: { value: 'coverage' } });
    fireEvent.keyDown(searchInput, { key: 'Escape' });
    fireEvent.keyDown(searchInput, { key: 'Enter' });
    await waitFor(() => {
      expect(searchTranscriptSpy).toHaveBeenCalledWith('coverage', undefined, 20);
      expect(screen.getByText('Cold Search Hits (1)')).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: /ses_cold_1#2/ }));
    await waitFor(() => {
      expect(screen.getByText(/\/repo\/cf · dreamed watermark: #-1/)).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: 'Clear' }));
    expect(screen.queryByText('Cold Search Hits (1)')).not.toBeInTheDocument();

    // Purge session -> button shows Purging…, then reports unresolved/retained remote blobs with Retry Purge
    fireEvent.click(screen.getByRole('button', { name: /Purge Session/ }));
    expect(screen.getByRole('button', { name: /Purging…/ })).toBeDisabled();
    listTranscriptsSpy.mockResolvedValueOnce({ sessions: [], total: 0 });
    resolvePurge({
      ok: true,
      session_id: 'ses_cold_1',
      removed_blobs: 1,
      removed_remote_blobs: 0,
      retained_other_destinations: 1,
      unresolved_remote_blobs: 2,
    });
    await waitFor(() => {
      expect(purgeSpy).toHaveBeenCalledWith('ses_cold_1');
      expect(screen.getByText('Purge incomplete for ses_cold_1')).toBeInTheDocument();
      expect(screen.getByText(/Unresolved remote: 2/)).toBeInTheDocument();
      expect(screen.getByText(/Retained on other destinations: 1/)).toBeInTheDocument();
      expect(screen.getByText('Select an archived conversation session on the left.')).toBeInTheDocument();
    });

    // SSE refreshTick bump preserves purge notice while revalidating transcripts
    listTranscriptsSpy.mockResolvedValueOnce({ sessions: [], total: 0 });
    rerender(<InboxEvalsView refreshTick={1} onOpenMemory={vi.fn()} />);
    await waitFor(() => {
      expect(screen.getByText('Purge incomplete for ses_cold_1')).toBeInTheDocument();
    });

    // Retry Purge clears unresolved warning and can be dismissed
    fireEvent.click(screen.getByRole('button', { name: 'Retry Purge' }));
    expect(screen.getByRole('button', { name: 'Retrying…' })).toBeDisabled();
    listTranscriptsSpy.mockResolvedValueOnce({ sessions: [], total: 0 });
    resolveRetryPurge({
      ok: true,
      session_id: 'ses_cold_1',
      removed_blobs: 0,
      removed_remote_blobs: 2,
      retained_other_destinations: 0,
      unresolved_remote_blobs: 0,
    });
    await waitFor(() => {
      expect(purgeSpy).toHaveBeenCalledTimes(2);
      expect(screen.getByText('Purged ses_cold_1')).toBeInTheDocument();
      expect(screen.getByText(/Remote removed: 2/)).toBeInTheDocument();
      expect(screen.queryByRole('button', { name: 'Retry Purge' })).not.toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: 'Dismiss' }));
    expect(screen.queryByText('Purged ses_cold_1')).not.toBeInTheDocument();

    // Trigger loadTranscripts with !selectedSession and non-empty sessions -> auto-selects sessions[0]
    listTranscriptsSpy.mockResolvedValueOnce({ sessions: [sess1], total: 1 });
    fireEvent.click(screen.getByLabelText('Undreamed only'));
    await waitFor(() => {
      expect(getTranscriptSpy).toHaveBeenLastCalledWith('ses_cold_1', 0, 60);
    });
  });

  it('supports batch-archiving selected learnings, archive_learning proposal badge, and preserves selection under SSE refreshTick', async () => {
    const l1 = makeLearning({ id: 'lrn_batch_1', external_dl_id: 'DL-20251127-001', status: 'inbox' });
    const l2 = makeLearning({ id: 'lrn_batch_2', external_dl_id: null, status: 'inbox', summary: 'One-off observation' });
    const l3 = makeLearning({ id: 'lrn_batch_3', external_dl_id: 'DL-20251127-003', status: 'archived', summary: 'Already archived' });
    const listLearningsSpy = vi.spyOn(api, 'listLearnings').mockResolvedValue({
      learnings: [l1, l2, l3],
      total: 3,
      status_counts: { inbox: 2, archived: 1 },
    });
    let resolveBatch!: (v: {
      ok: boolean;
      dry_run: boolean;
      matched_count: number;
      archived_count: number;
      archived_ids: string[];
    }) => void;
    const batchSpy = vi.spyOn(api, 'archiveLearningsBatch').mockImplementation(
      () =>
        new Promise((res) => {
          resolveBatch = res;
        })
    );
    const archiveProp = makeProposal({
      id: 'prop_arch',
      kind: 'archive_learning',
      status: 'pending',
      title: 'Archive stale observations',
      target_memory_key: 'inbox:archive',
      source_learning_ids: ['lrn_batch_1', 'lrn_batch_2'],
    });
    vi.spyOn(api, 'listReflections').mockResolvedValue({ proposals: [archiveProp] });
    vi.spyOn(api, 'dreamStatus').mockResolvedValue({
      undreamed_sessions: 0,
      undreamed_turns: 0,
      undreamed_signal_turns: 0,
      recommended: false,
      recommendation_reason: '',
      active_lease: null,
      last_completed_run: null,
      recent_runs: [],
    });

    const { rerender } = render(<InboxEvalsView refreshTick={0} onOpenMemory={vi.fn()} />);

    await waitFor(() => {
      expect(screen.getByText('One-off observation')).toBeInTheDocument();
    });

    // Toggle individual selection on and off
    const cb1 = screen.getByLabelText('Select DL-20251127-001') as HTMLInputElement;
    const cb2 = screen.getByLabelText('Select lrn_batch_2') as HTMLInputElement;
    expect(screen.queryByLabelText('Select DL-20251127-003')).not.toBeInTheDocument();
    fireEvent.click(cb1);
    expect(cb1.checked).toBe(true);
    expect(screen.getByRole('button', { name: /Archive Selected \(1\)/ })).toBeInTheDocument();

    // SSE refreshTick bump must preserve active user selection while revalidating server data
    rerender(<InboxEvalsView refreshTick={1} onOpenMemory={vi.fn()} />);
    await waitFor(() => {
      expect(listLearningsSpy).toHaveBeenCalledTimes(2);
    });
    expect((screen.getByLabelText('Select DL-20251127-001') as HTMLInputElement).checked).toBe(true);
    expect(screen.getByRole('button', { name: /Archive Selected \(1\)/ })).toBeInTheDocument();

    // Deselect single checkbox, then toggle Select page -> Clear selection -> Select page
    fireEvent.click(cb1);
    expect(cb1.checked).toBe(false);
    fireEvent.click(screen.getByRole('button', { name: /Select page \(2\)/ }));
    expect(cb1.checked).toBe(true);
    expect(cb2.checked).toBe(true);
    fireEvent.click(screen.getByRole('button', { name: 'Clear selection' }));
    expect(cb1.checked).toBe(false);
    fireEvent.click(screen.getByRole('button', { name: /Select page \(2\)/ }));

    // Batch archive selected learnings (covers Archiving… disabled state & completion)
    fireEvent.click(screen.getByRole('button', { name: /Archive Selected \(2\)/ }));
    expect(screen.getByRole('button', { name: /Archiving…/ })).toBeDisabled();
    resolveBatch({
      ok: true,
      dry_run: false,
      matched_count: 2,
      archived_count: 2,
      archived_ids: ['lrn_batch_1', 'lrn_batch_2'],
    });
    await waitFor(() => {
      expect(batchSpy).toHaveBeenCalledWith({ ids: ['lrn_batch_1', 'lrn_batch_2'] });
      expect(screen.queryByRole('button', { name: /Archive Selected/ })).not.toBeInTheDocument();
    });

    // Switch to Reflections tab and verify archive_learning badge + inbox:archive non-link tag
    fireEvent.click(screen.getByRole('button', { name: /Reflections/ }));
    await waitFor(() => {
      expect(screen.getByText('archive_learning')).toBeInTheDocument();
      expect(screen.getByText('inbox:archive')).toBeInTheDocument();
    });
  });

  it('ignores out-of-order stale responses across learnings, evals, reflections, and transcripts', async () => {
    let resolveStaleLearnings!: (v: Awaited<ReturnType<typeof api.listLearnings>>) => void;
    vi.spyOn(api, 'listLearnings')
      .mockImplementationOnce(
        () =>
          new Promise((res) => {
            resolveStaleLearnings = res;
          })
      )
      .mockResolvedValue({
        learnings: [makeLearning({ id: 'lrn_fresh', summary: 'Fresh Learning Summary' })],
        total: 1,
        status_counts: { inbox: 1 },
      });

    let resolveStaleEvals!: (v: Awaited<ReturnType<typeof api.listEvals>>) => void;
    vi.spyOn(api, 'listEvals')
      .mockImplementationOnce(
        () =>
          new Promise((res) => {
            resolveStaleEvals = res;
          })
      )
      .mockResolvedValue({
        eval_cases: [makeEval({ id: 'ev_fresh', case_id: 'eval.fresh', question: 'Fresh Eval Question?' })],
        total: 1,
        latest_runs: [],
      });

    let resolveStaleRefl!: (v: { proposals: ReflectionProposal[] }) => void;
    vi.spyOn(api, 'listReflections')
      .mockImplementationOnce(
        () =>
          new Promise((res) => {
            resolveStaleRefl = res;
          })
      )
      .mockResolvedValue({
        proposals: [makeProposal({ id: 'prop_fresh', title: 'Fresh Reflection Proposal' })],
      });
    vi.spyOn(api, 'dreamStatus').mockResolvedValue({
      undreamed_sessions: 0,
      undreamed_turns: 0,
      undreamed_signal_turns: 0,
      recommended: false,
      recommendation_reason: '',
      active_lease: null,
      last_completed_run: null,
      recent_runs: [],
    });

    const mkSess = (id: string) => ({
      session_id: id,
      scope_id: 'personal',
      host: 'codex',
      cwd: '',
      repo_root: '',
      workstream_id: null,
      turn_count: 1,
      user_turn_count: 1,
      signal_count: 0,
      dreamed_up_to_turn: -1,
      first_ts: '2026-01-17T00:00:00Z',
      last_ts: '2026-01-17T00:01:00Z',
      purged: false,
    });
    let resolveStaleTranscripts!: (v: { sessions: ReturnType<typeof mkSess>[]; total: number }) => void;
    vi.spyOn(api, 'listTranscripts')
      .mockImplementationOnce(
        () =>
          new Promise((res) => {
            resolveStaleTranscripts = res;
          })
      )
      .mockResolvedValue({
        sessions: [mkSess('ses_fresh_1'), mkSess('ses_fresh_2')],
        total: 2,
      });

    let resolveStaleSessDetail!: (v: { session: ReturnType<typeof mkSess>; turns: never[] }) => void;
    vi.spyOn(api, 'getTranscriptSession')
      .mockImplementationOnce(
        () =>
          new Promise((res) => {
            resolveStaleSessDetail = res;
          })
      )
      .mockResolvedValue({
        session: mkSess('ses_fresh_2'),
        turns: [],
      });

    const { rerender } = render(<InboxEvalsView refreshTick={0} onOpenMemory={vi.fn()} />);
    rerender(<InboxEvalsView refreshTick={1} onOpenMemory={vi.fn()} />);
    await waitFor(() => expect(screen.getByText('Fresh Learning Summary')).toBeInTheDocument());
    resolveStaleLearnings({
      learnings: [makeLearning({ id: 'lrn_stale', summary: 'Stale Learning Summary' })],
      total: 1,
      status_counts: { inbox: 1 },
    });
    await Promise.resolve();
    expect(screen.queryByText('Stale Learning Summary')).not.toBeInTheDocument();

    // Evals stale guard
    fireEvent.click(screen.getByRole('button', { name: /Behavior Evals/ }));
    rerender(<InboxEvalsView refreshTick={2} onOpenMemory={vi.fn()} />);
    await waitFor(() => expect(screen.getAllByText('Fresh Eval Question?').length).toBeGreaterThan(0));
    resolveStaleEvals({
      eval_cases: [makeEval({ id: 'ev_stale', case_id: 'eval.stale', question: 'Stale Eval Question?' })],
      total: 1,
      latest_runs: [],
    });
    await Promise.resolve();
    expect(screen.queryByText('Stale Eval Question?')).not.toBeInTheDocument();

    // Reflections stale guard
    fireEvent.click(screen.getByRole('button', { name: /Reflections/ }));
    rerender(<InboxEvalsView refreshTick={3} onOpenMemory={vi.fn()} />);
    await waitFor(() => expect(screen.getByText('Fresh Reflection Proposal')).toBeInTheDocument());
    resolveStaleRefl({
      proposals: [makeProposal({ id: 'prop_stale', title: 'Stale Reflection Proposal' })],
    });
    await Promise.resolve();
    expect(screen.queryByText('Stale Reflection Proposal')).not.toBeInTheDocument();

    // Transcripts list & session detail stale guards
    fireEvent.click(screen.getByRole('button', { name: /Cold Archive/ }));
    rerender(<InboxEvalsView refreshTick={4} onOpenMemory={vi.fn()} />);
    await waitFor(() => expect(screen.getByText('ses_fresh_2')).toBeInTheDocument());
    resolveStaleTranscripts({ sessions: [mkSess('ses_stale_list')], total: 1 });
    await Promise.resolve();
    expect(screen.queryByText('ses_stale_list')).not.toBeInTheDocument();

    fireEvent.click(screen.getByText('ses_fresh_2'));
    await waitFor(() => expect(screen.getAllByText('ses_fresh_2').length).toBeGreaterThanOrEqual(1));
    resolveStaleSessDetail({ session: mkSess('ses_stale_detail'), turns: [] });
    await Promise.resolve();
    expect(screen.queryByText('ses_stale_detail')).not.toBeInTheDocument();
  });
});
