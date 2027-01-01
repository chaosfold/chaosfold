import { describe, it, expect, vi, beforeEach } from 'vitest';
import { act, render, screen, fireEvent, waitFor } from '@testing-library/react';
import { InboxEvalsView } from '../InboxEvalsView';
import { api, ApiError, setActiveScopeFilter } from '../../lib/api';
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
    setActiveScopeFilter('all');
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

    // Before prefetch resolves, Behavior Evals omits dishonest (0)
    expect(screen.getByRole('button', { name: 'Behavior Evals' })).toBeInTheDocument();
    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Behavior Evals (0)' })).toBeInTheDocument();
    });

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
        expected_revision: '',
      });
      expect(screen.queryByRole('button', { name: 'Save Eval Case' })).not.toBeInTheDocument();
    });

    // S7_12: duplicate case_id returning 409 keeps form open with inline alert and draft intact
    recordEvalSpy.mockRejectedValueOnce(new ApiError(409, 'revision_conflict'));
    fireEvent.click(screen.getByRole('button', { name: '+ New' }));
    fireEvent.change(screen.getByPlaceholderText(/case_id/), { target: { value: 'CASE-PASS' } });
    fireEvent.change(screen.getByPlaceholderText('Question to verify…'), {
      target: { value: 'Duplicate question' },
    });
    fireEvent.click(screen.getByRole('button', { name: 'Save Eval Case' }));
    await waitFor(() => {
      expect(screen.getByRole('alert')).toHaveTextContent(/already exists \(409 Conflict\)/);
    });
    expect(screen.getByDisplayValue('CASE-PASS')).toBeInTheDocument();
    expect(screen.getByDisplayValue('Duplicate question')).toBeInTheDocument();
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

    // Switching to Traces when api.traces rejects surfaces inline alert without fake empty state
    vi.spyOn(api, 'traces').mockRejectedValueOnce(new Error('transient trace error'));
    fireEvent.click(screen.getByRole('button', { name: /Recall Traces/ }));
    await waitFor(() => {
      expect(screen.getByRole('alert')).toHaveTextContent(/transient trace error/);
    });
    expect(screen.queryByText(/No recall traces logged yet/)).not.toBeInTheDocument();
  });

  it('S7b_01: handles Object.prototype keys (constructor, toString, __proto__) as eval case_ids without crashing', async () => {
    vi.spyOn(api, 'listLearnings').mockResolvedValue({
      learnings: [],
      total: 0,
      status_counts: {},
    });
    const protoCases = [
      makeEval({ id: 'ev_ctor', case_id: 'constructor', question: 'Constructor edge case?' }),
      makeEval({ id: 'ev_tostr', case_id: 'toString', question: 'toString edge case?' }),
      makeEval({ id: 'ev_proto', case_id: '__proto__', question: 'Proto edge case?' }),
    ];
    vi.spyOn(api, 'listEvals').mockResolvedValue({
      eval_cases: protoCases,
      total: 3,
      latest_runs: [
        {
          run_id: 'run_proto',
          case_id: 'toString',
          scope_id: 'personal',
          verdict: 'pass',
          trace_id: 'trc_proto',
          summary: {},
          ran_at: '2026-02-01T00:00:00Z',
        },
      ],
    });

    render(<InboxEvalsView refreshTick={0} onOpenMemory={vi.fn()} />);
    fireEvent.click(screen.getByRole('button', { name: /Behavior Evals/ }));
    await waitFor(() => {
      expect(screen.getAllByText('Constructor edge case?').length).toBeGreaterThan(0);
    });
    expect(screen.queryByText(/Latest Verdict:/)).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: /toString edge case/ }));
    await waitFor(() => {
      expect(screen.getByText('Latest Verdict: PASS')).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: /Proto edge case/ }));
    await waitFor(() => {
      expect(screen.getAllByText('Proto edge case?').length).toBeGreaterThan(0);
    });
    expect(screen.queryByText(/Latest Verdict:/)).not.toBeInTheDocument();
  });

  it('distinguishes generic 409 conflict from revision_conflict when creating evals', async () => {
    vi.spyOn(api, 'listLearnings').mockResolvedValue({
      learnings: [],
      total: 0,
      status_counts: {},
    });
    vi.spyOn(api, 'listEvals').mockResolvedValue({
      eval_cases: [],
      total: 0,
      latest_runs: [],
    });
    vi.spyOn(api, 'recordEval').mockRejectedValueOnce(
      new ApiError(409, 'Policy lock active on this scope', {
        error: 'policy_locked',
        message: 'Policy lock active on this scope',
      })
    );

    render(<InboxEvalsView refreshTick={0} onOpenMemory={vi.fn()} />);
    fireEvent.click(screen.getByRole('button', { name: /Behavior Evals/ }));
    await waitFor(() => expect(screen.getByRole('button', { name: '+ New' })).toBeInTheDocument());
    fireEvent.click(screen.getByRole('button', { name: '+ New' }));
    fireEvent.change(screen.getByPlaceholderText(/case_id/), {
      target: { value: 'eval_policy_409' },
    });
    fireEvent.change(screen.getByPlaceholderText('Question to verify…'), {
      target: { value: 'Does generic 409 keep its message?' },
    });
    fireEvent.click(screen.getByRole('button', { name: 'Save Eval Case' }));

    await waitFor(() => {
      expect(screen.getByRole('alert')).toHaveTextContent(/Policy lock active on this scope/);
    });
    expect(screen.getByRole('alert')).not.toHaveTextContent(/already exists/);
  });

  it('prevents stale eval badge prefetch from overwriting fresh list total and releases creating lock on scope-filter switch', async () => {
    setActiveScopeFilter('all');
    vi.spyOn(api, 'listLearnings').mockResolvedValue({
      learnings: [],
      total: 0,
      status_counts: {},
    });
    let resolveStaleBadge!: (v: Awaited<ReturnType<typeof api.listEvals>>) => void;
    vi.spyOn(api, 'listEvals').mockImplementation((params) => {
      if (params?.limit === 1) {
        return new Promise((r) => {
          resolveStaleBadge = r;
        });
      }
      return Promise.resolve({
        eval_cases: [makeEval({ id: 'ev_1', case_id: 'CASE-1', question: 'Live question?' })],
        total: 12,
        latest_runs: [],
      });
    });

    let resolveCreate!: (v: Awaited<ReturnType<typeof api.recordEval>>) => void;
    vi.spyOn(api, 'recordEval').mockImplementationOnce(
      () => new Promise((r) => { resolveCreate = r; })
    );

    render(<InboxEvalsView refreshTick={0} scopeGen={0} onOpenMemory={vi.fn()} />);

    // Immediately switch to Behavior Evals while initial badge prefetch (limit: 1) is still in flight
    fireEvent.click(screen.getByRole('button', { name: 'Behavior Evals' }));
    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Behavior Evals (12)' })).toBeInTheDocument();
    });

    // Late stale badge prefetch resolves with old total: 1 -> MUST NOT clobber Behavior Evals (12)!
    await act(async () => {
      resolveStaleBadge({ eval_cases: [], total: 1 });
    });
    expect(screen.getByRole('button', { name: 'Behavior Evals (12)' })).toBeInTheDocument();

    // Creating eval when scope filter changes mid-flight without scopeGen bump still releases Save button
    fireEvent.click(screen.getByRole('button', { name: '+ New' }));
    fireEvent.change(screen.getByPlaceholderText(/case_id/), { target: { value: 'eval_scope_rel' } });
    fireEvent.change(screen.getByPlaceholderText('Question to verify…'), {
      target: { value: 'Releases creating?' },
    });
    fireEvent.click(screen.getByRole('button', { name: 'Save Eval Case' }));
    expect(screen.getByRole('button', { name: 'Saving…' })).toBeDisabled();

    setActiveScopeFilter('project:team-alpha');
    try {
      await act(async () => {
        resolveCreate({
          ok: true,
          eval_case: makeEval({ id: 'ev_new', case_id: 'eval_scope_rel' }),
        });
      });
      await waitFor(() => {
        expect(screen.getByRole('button', { name: 'Save Eval Case' })).not.toBeDisabled();
      });
    } finally {
      setActiveScopeFilter('all');
    }
  });

  it('keeps newer inactive badge total when switching Evals -> Learning Inbox while older listEvals is in flight', async () => {
    setActiveScopeFilter('all');
    vi.spyOn(api, 'listLearnings').mockResolvedValue({
      learnings: [],
      total: 0,
      status_counts: {},
    });
    let resolveOldList!: (v: Awaited<ReturnType<typeof api.listEvals>>) => void;
    let resolveNewBadge!: (v: Awaited<ReturnType<typeof api.listEvals>>) => void;
    let badgeCalls = 0;
    vi.spyOn(api, 'listEvals').mockImplementation((params) => {
      if (params?.limit === 1) {
        badgeCalls += 1;
        if (badgeCalls === 1) return Promise.resolve({ eval_cases: [], total: 10 });
        return new Promise((r) => {
          resolveNewBadge = r;
        });
      }
      return new Promise((r) => {
        resolveOldList = r;
      });
    });

    render(<InboxEvalsView refreshTick={0} scopeGen={0} onOpenMemory={vi.fn()} />);
    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Behavior Evals (10)' })).toBeInTheDocument();
    });

    // Open Behavior Evals (starts slow unfiltered listEvals with stale total 10), then switch back to Learning Inbox (starts newer badge prefetch total 11)
    fireEvent.click(screen.getByRole('button', { name: 'Behavior Evals (10)' }));
    fireEvent.click(screen.getByRole('button', { name: /Learning Inbox/ }));

    // Older list resolves BEFORE newer badge -> MUST NOT cancel newer badge or overwrite with 10 once 11 arrives!
    await act(async () => {
      resolveOldList({ eval_cases: [], total: 10 });
    });
    await act(async () => {
      resolveNewBadge({ eval_cases: [], total: 11 });
    });
    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Behavior Evals (11)' })).toBeInTheDocument();
    });
  });

  it('commits unfiltered Behavior Evals badge even if user starts filtering before initial listEvals resolves', async () => {
    setActiveScopeFilter('all');
    vi.spyOn(api, 'listLearnings').mockResolvedValue({
      learnings: [],
      total: 0,
      status_counts: {},
    });
    let resolveUnfiltered!: (v: Awaited<ReturnType<typeof api.listEvals>>) => void;
    let resolveFiltered!: (v: Awaited<ReturnType<typeof api.listEvals>>) => void;
    vi.spyOn(api, 'listEvals').mockImplementation((params) => {
      if (params?.limit === 1) return new Promise(() => {});
      if (params?.q) {
        return new Promise((r) => {
          resolveFiltered = r;
        });
      }
      return new Promise((r) => {
        resolveUnfiltered = r;
      });
    });

    render(<InboxEvalsView refreshTick={0} scopeGen={0} onOpenMemory={vi.fn()} />);
    fireEvent.click(screen.getByRole('button', { name: 'Behavior Evals' }));
    fireEvent.change(screen.getByPlaceholderText(/Search .* behavior eval cases/i), {
      target: { value: 'raft' },
    });

    await act(async () => {
      resolveUnfiltered({ eval_cases: [makeEval({ id: 'ev_u', case_id: 'CASE-U' })], total: 9 });
      resolveFiltered({ eval_cases: [makeEval({ id: 'ev_f', case_id: 'CASE-F' })], total: 1 });
    });
    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Behavior Evals (9)' })).toBeInTheDocument();
      expect(screen.getAllByText('CASE-F').length).toBeGreaterThanOrEqual(1);
    });
    expect(screen.queryByText('CASE-U')).not.toBeInTheDocument();
  });
});
