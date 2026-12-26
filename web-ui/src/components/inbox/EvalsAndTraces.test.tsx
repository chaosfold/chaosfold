import { describe, it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/react';
import { InboxEvalsView } from '../InboxEvalsView';
import { api } from '../../lib/api';
import type { ReflectionProposal } from '../../types';
import {
  makeEval,
  makeLearning,
  makeProposal,
  makeTrace,
} from '../../test/appMemory/inboxFixtures';

describe('InboxEvalsView Behavior Evals, Recall Traces & Stale Guards', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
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

    expect(screen.getByRole('button', { name: /Behavior Evals \(750\)/ })).toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: /Behavior Evals/ }));
    await waitFor(() => {
      expect(screen.getByText('Select an eval case on the left.')).toBeInTheDocument();
    });

    rerender(<InboxEvalsView refreshTick={1} onOpenMemory={onOpenMemory} />);
    await waitFor(() => {
      expect(
        screen.getByText('Use MetricsApi fetch_spans as the primary source for EU services.')
      ).toBeInTheDocument();
    });
    expect(screen.getByText('#telemetry')).toBeInTheDocument();
    expect(screen.getByText('Required Facts (1)')).toBeInTheDocument();
    expect(screen.getByText('MetricsApi is primary for EU')).toBeInTheDocument();
    expect(screen.getByText('Forbidden Stale / Wrong Claims (1)')).toBeInTheDocument();
    expect(screen.getByText('Use LegacyLog for EU/US by default')).toBeInTheDocument();
    expect(screen.getByRole('button', { name: /Behavior Evals \(65\)/ })).toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: /telemetry\.span\.data/ }));
    expect(onOpenMemory).toHaveBeenCalledWith('telemetry.span.data');

    fireEvent.click(screen.getByRole('button', { name: /Fallback eval description/ }));
    expect(screen.getByText('Answer from legacy answer field')).toBeInTheDocument();
    expect(screen.queryByText(/Required Facts/)).not.toBeInTheDocument();
    expect(screen.queryByText(/Forbidden Stale/)).not.toBeInTheDocument();
    expect(screen.queryByText('Provenance Source Memories')).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: /Case without answer or evidence/ }));
    expect(screen.queryByText('Active Reference Answer')).not.toBeInTheDocument();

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

  it('supports Behavior Evals verdict badges, case registry banner, and creating a new eval case', async () => {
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

    const recordEvalSpy = vi.spyOn(api, 'recordEval').mockResolvedValueOnce({
      ok: true,
      eval_case: evalCreated,
    });

    render(<InboxEvalsView refreshTick={0} onOpenMemory={vi.fn()} />);

    fireEvent.click(screen.getByRole('button', { name: /Behavior Evals/ }));
    await waitFor(() => {
      expect(screen.getByText('Latest Verdict: PASS')).toBeInTheDocument();
    });
    expect(screen.getByText(/Case Registry/)).toBeInTheDocument();
    expect(screen.getByText('pass')).toBeInTheDocument();
    expect(screen.getByText('warn')).toBeInTheDocument();
    expect(screen.getByText('fail')).toBeInTheDocument();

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
          makeTrace({
            trace_id: 'tr_stale',
            outcome: 'stale',
            question: 'Old API?',
            notes: 'Outdated',
          }),
          makeTrace({ trace_id: 'tr_other', outcome: 'partial', question: 'Partial?', notes: '' }),
        ],
      });

    const { rerender } = render(<InboxEvalsView refreshTick={0} onOpenMemory={vi.fn()} />);

    fireEvent.click(screen.getByRole('button', { name: /Recall Traces/ }));
    await waitFor(() => {
      expect(screen.getByText(/No recall traces logged yet/)).toBeInTheDocument();
    });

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

    fireEvent.click(screen.getByRole('button', { name: /Learning Inbox/ }));
    await waitFor(() => {
      expect(screen.getByPlaceholderText(/Search daily learnings/)).toBeInTheDocument();
    });
    expect(listLearningsSpy).toHaveBeenCalledTimes(2);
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
        eval_cases: [
          makeEval({ id: 'ev_fresh', case_id: 'eval.fresh', question: 'Fresh Eval Question?' }),
        ],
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
    let resolveStaleTranscripts!: (v: {
      sessions: ReturnType<typeof mkSess>[];
      total: number;
    }) => void;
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

    let resolveStaleSessDetail!: (v: {
      session: ReturnType<typeof mkSess>;
      turns: never[];
    }) => void;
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

    fireEvent.click(screen.getByRole('button', { name: /Behavior Evals/ }));
    rerender(<InboxEvalsView refreshTick={2} onOpenMemory={vi.fn()} />);
    await waitFor(() => expect(screen.getAllByText('Fresh Eval Question?').length).toBeGreaterThan(0));
    resolveStaleEvals({
      eval_cases: [
        makeEval({ id: 'ev_stale', case_id: 'eval.stale', question: 'Stale Eval Question?' }),
      ],
      total: 1,
      latest_runs: [],
    });
    await Promise.resolve();
    expect(screen.queryByText('Stale Eval Question?')).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: /Reflections/ }));
    rerender(<InboxEvalsView refreshTick={3} onOpenMemory={vi.fn()} />);
    await waitFor(() => expect(screen.getByText('Fresh Reflection Proposal')).toBeInTheDocument());
    resolveStaleRefl({
      proposals: [makeProposal({ id: 'prop_stale', title: 'Stale Reflection Proposal' })],
    });
    await Promise.resolve();
    expect(screen.queryByText('Stale Reflection Proposal')).not.toBeInTheDocument();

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

    // Switching to Traces when api.traces rejects handles rejection without crashing
    vi.spyOn(api, 'traces').mockRejectedValueOnce(new Error('transient trace error'));
    fireEvent.click(screen.getByRole('button', { name: /Recall Traces/ }));
    await waitFor(() => {
      expect(screen.getByText(/No recall traces logged yet/)).toBeInTheDocument();
    });
  });
});
