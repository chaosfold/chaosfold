import { act, renderHook, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { useEvalsState } from './useEvalsState';
import { api, setActiveSpace } from '../../lib/api';
import type { EvalCaseRecord } from '../../types';

function makeEval(id: string, caseId: string, status = 'verified', answer = 'Ans v1'): EvalCaseRecord {
  return {
    id,
    case_id: caseId,
    scope_id: 'personal',
    suite: 'default',
    case_type: 'qa',
    status,
    description: '',
    question: `Question for ${caseId}`,
    active_answer_id: 'a1',
    current_answer: { answer, required_facts: [], forbidden_facts: [] },
    answer_history: [],
    evidence: { source_memory_ids: [] },
    diagnostics: {},
    tags: ['ui'],
    updated_at: '2026-02-12T10:00:00Z',
  };
}

describe('useEvalsState (P2-12 draft guard, latest filters, ID-derived selection)', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
    setActiveSpace('default');
  });

  it('derives selectedEval by ID so background refreshTick updates detail live', async () => {
    const v1 = makeEval('ev_1', 'CASE-1', 'draft', 'Initial answer');
    const v2 = makeEval('ev_1', 'CASE-1', 'verified', 'Updated answer via SSE');
    const listSpy = vi
      .spyOn(api, 'listEvals')
      .mockResolvedValueOnce({ eval_cases: [v1], total: 1, latest_runs: [] })
      .mockResolvedValueOnce({ eval_cases: [v2], total: 1, latest_runs: [] });

    const { result, rerender } = renderHook(
      ({ tick }) => useEvalsState(true, tick),
      { initialProps: { tick: 0 } }
    );

    await waitFor(() => expect(result.current.selectedEval?.status).toBe('draft'));
    expect(result.current.selectedEval?.current_answer.answer).toBe('Initial answer');

    rerender({ tick: 1 });
    await waitFor(() => expect(result.current.selectedEval?.status).toBe('verified'));
    expect(result.current.selectedEval?.current_answer.answer).toBe('Updated answer via SSE');
    expect(listSpy).toHaveBeenCalledTimes(2);
  });

  it('preserves newer draft edits made while recordEval is in flight and reloads with latest filters', async () => {
    const created = makeEval('ev_new', 'CASE-NEW', 'verified', 'A');
    const listSpy = vi.spyOn(api, 'listEvals').mockResolvedValue({
      eval_cases: [created],
      total: 1,
      latest_runs: [],
    });

    let resolveCreate!: (val: { ok: boolean; eval_case: EvalCaseRecord }) => void;
    vi.spyOn(api, 'recordEval').mockImplementation(
      () =>
        new Promise((resolve) => {
          resolveCreate = resolve;
        })
    );

    const { result } = renderHook(() => useEvalsState(true, 0));
    await waitFor(() => expect(listSpy).toHaveBeenCalledTimes(1));

    act(() => {
      result.current.newEvalForm.setNewEvalOpen(true);
      result.current.newEvalForm.patchDraft({ caseId: 'CASE-NEW', question: 'Q1' });
    });

    let createPromise!: Promise<void>;
    act(() => {
      createPromise = result.current.newEvalForm.handleCreateEval();
    });

    // User keeps typing a follow-up draft AND changes filter while create is still in flight
    act(() => {
      result.current.newEvalForm.patchDraft({ question: 'Q2 next draft' });
      result.current.setEQuery('filtered-term');
    });

    await act(async () => {
      resolveCreate({ ok: true, eval_case: created });
      await createPromise;
    });

    // Newer draft edits MUST survive (form stays open and preserves Q2)
    expect(result.current.newEvalForm.newEvalOpen).toBe(true);
    expect(result.current.newEvalForm.draft.question).toBe('Q2 next draft');
    // Post-create list reload MUST use latest filter ref ('filtered-term'), not stale '',
    // while unfiltered badge count refreshes via limit: 1 so the tab badge stays truthful.
    const listCalls = listSpy.mock.calls.map(([p]) => p).filter((p) => p?.limit === 30);
    expect(listCalls[listCalls.length - 1]?.q).toBe('filtered-term');
    expect(listSpy.mock.calls.some(([p]) => p?.limit === 1 && p?.offset === 0)).toBe(true);
  });

  it('drops stale in-flight listEvals response after space switch', async () => {
    let resolveFetch!: (val: { eval_cases: EvalCaseRecord[]; total: number; latest_runs: [] }) => void;
    vi.spyOn(api, 'listEvals').mockImplementation(
      () =>
        new Promise((resolve) => {
          resolveFetch = resolve;
        })
    );

    const { result } = renderHook(() => useEvalsState(true, 0));
    setActiveSpace('other-space');

    await act(async () => {
      resolveFetch({
        eval_cases: [makeEval('ev_stale', 'CASE-STALE')],
        total: 1,
        latest_runs: [],
      });
    });

    expect(result.current.evals).toHaveLength(0);
    expect(result.current.selectedEval).toBeNull();
  });

  it('does not override a newer user eval selection when an in-flight recordEval resolves late (P2-06)', async () => {
    const existingB = makeEval('ev_b', 'CASE-B', 'active', 'Answer B');
    const createdA = makeEval('ev_a', 'CASE-A', 'active', 'Answer A');
    const listSpy = vi
      .spyOn(api, 'listEvals')
      .mockResolvedValueOnce({ eval_cases: [existingB], total: 1, latest_runs: [] })
      .mockResolvedValue({ eval_cases: [createdA, existingB], total: 2, latest_runs: [] });

    let resolveCreate!: (val: { ok: boolean; eval_case: EvalCaseRecord }) => void;
    vi.spyOn(api, 'recordEval').mockImplementation(
      () =>
        new Promise((resolve) => {
          resolveCreate = resolve;
        })
    );

    const { result } = renderHook(() => useEvalsState(true, 0));
    await waitFor(() => expect(listSpy).toHaveBeenCalledTimes(1));

    act(() => {
      result.current.newEvalForm.setNewEvalOpen(true);
      result.current.newEvalForm.patchDraft({ caseId: 'CASE-A', question: 'Q-A?' });
    });

    let createPromise!: Promise<void>;
    act(() => {
      createPromise = result.current.newEvalForm.handleCreateEval();
    });

    // While CASE-A creation is still in flight, user explicitly selects existing CASE-B
    act(() => {
      result.current.setSelectedEval(existingB);
    });

    await act(async () => {
      resolveCreate({ ok: true, eval_case: createdA });
      await createPromise;
    });

    // List refreshed with both evals, form closed, AND user's newer selection CASE-B survived!
    expect(result.current.evals.map((e) => e.id)).toEqual(['ev_a', 'ev_b']);
    expect(result.current.newEvalForm.newEvalOpen).toBe(false);
    expect(result.current.selectedEval?.id).toBe('ev_b');
  });
});
