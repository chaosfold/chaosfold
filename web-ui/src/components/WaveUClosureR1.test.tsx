import { describe, it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor, renderHook, act } from '@testing-library/react';
import { ApiError, api, isRevisionConflictError, extractConflictCurrent, setActiveScopeFilter } from '../lib/api';
import { TodoDetailModal } from './TodoDetailModal';
import { WorkstreamsView } from './WorkstreamsView';
import { useTranscriptsState } from './inbox/useTranscriptsState';
import { useLearningsState } from './inbox/useLearningsState';
import { MemoryInspector } from './MemoryInspector';
import { makeSummary, makeWorkstream } from '../test/workstreams/workstreamsFixtures';
import { makeMemory } from '../test/appMemory/memoryFixtures';
import type { LearningRecord, Todo, TranscriptSessionSummary } from '../types';

vi.mock('mermaid', () => ({
  default: {
    initialize: vi.fn(),
    render: vi.fn().mockResolvedValue({ svg: '<svg data-testid="mermaid-svg"><text>Flow</text></svg>' }),
  },
}));

function makeTodo(overrides: Partial<Todo> = {}): Todo {
  return {
    id: 'tod_r1_1',
    title: 'Review Diagram',
    description: '```mermaid\nflowchart TD\nA-->B\n```',
    priority: 1,
    status: 'next',
    workstream_id: null,
    blocker_reason: '',
    due_at: null,
    source: 'ui',
    tags: [],
    attachments: [],
    created_at: '2026-01-20T00:00:00Z',
    updated_at: '2026-01-20T00:00:00Z',
    revision: 'rev-1',
    scope_id: 'project:demo-lab',
    ...overrides,
  };
}

describe('Wave U R1 Interactive Closure & Security/Race Regressions', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
    setActiveScopeFilter('all');
  });

  it('rejects generic 409 bodies in isRevisionConflictError while accepting revision_conflict payloads', () => {
    expect(
      isRevisionConflictError(new ApiError(409, 'Conflict', { error: 'slug_exists', current: { status: 'busy' } }))
    ).toBe(false);
    expect(
      isRevisionConflictError(new ApiError(409, 'Duplicate slug conflict', { message: 'busy', current: { status: 'busy' } }))
    ).toBe(false);
    expect(
      isRevisionConflictError(new ApiError(409, 'revision_conflict', { error: 'revision_conflict', actual: 'r2' }))
    ).toBe(true);
    expect(
      isRevisionConflictError(new ApiError(409, 'revision_conflict', { current: { revision: 'r4' } }))
    ).toBe(true);
    expect(
      extractConflictCurrent<Todo>(
        new ApiError(409, 'revision_conflict', { error: 'revision_conflict', current: { status: 'busy' } }),
        (v) => typeof v.id === 'string' && typeof v.title === 'string'
      )
    ).toBeNull();
  });

  it('closes only MermaidExpandedModal on Escape without closing parent TodoDetailModal', async () => {
    const onClose = vi.fn();
    render(<TodoDetailModal todo={makeTodo()} mode="view" onClose={onClose} />);

    const expandBtn = await screen.findByRole('button', { name: 'Expand diagram' });
    fireEvent.click(expandBtn);
    expect(screen.getByRole('dialog', { name: 'Expanded Mermaid diagram' })).toBeInTheDocument();

    fireEvent.keyDown(window, { key: 'Escape' });
    await waitFor(() =>
      expect(screen.queryByRole('dialog', { name: 'Expanded Mermaid diagram' })).not.toBeInTheDocument()
    );
    expect(onClose).not.toHaveBeenCalled();
    expect(screen.getByRole('dialog', { name: 'Todo document: Review Diagram' })).toBeInTheDocument();

    fireEvent.keyDown(window, { key: 'Escape' });
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it('keeps Workstream draft & disables Overwrite when 409 reload fails, and preserves draft on failed Reload Latest', async () => {
    const ws = makeWorkstream({ id: 'ws_r1_1', slug: 'r1-ws', title: 'R1 Workstream', revision: 'r1' });
    const summary = makeSummary({ id: 'ws_r1_1', slug: 'r1-ws', title: 'R1 Workstream', revision: 'r1' });
    vi.spyOn(api, 'listWorkstreams').mockResolvedValue({ workstreams: [summary] });
    vi.spyOn(api, 'graphOverview').mockResolvedValue({
      init_keys: [], domain_counts: {}, nodes: [], edges: [],
    });
    const detailSpy = vi
      .spyOn(api, 'getWorkstreamDetail')
      .mockResolvedValueOnce({
        workstream: ws,
        refs_total: 0,
        refs_preview: [],
        todos: [],
        learnings_total: 0,
        learnings: [],
        timeline: [],
      })
      .mockRejectedValueOnce(new Error('detail offline 1'))
      .mockRejectedValueOnce(new Error('detail offline 2'));
    vi.spyOn(api, 'manageWorkstream').mockRejectedValueOnce(
      new ApiError(409, 'revision_conflict', { error: 'revision_conflict' })
    );

    render(<WorkstreamsView initialSlug="r1-ws" refreshTick={0} onOpenMemory={vi.fn()} />);
    await waitFor(() => expect(screen.getByRole('button', { name: /Edit Doc/i })).toBeInTheDocument());

    fireEvent.click(screen.getByRole('button', { name: /Edit Doc/i }));
    fireEvent.change(screen.getByPlaceholderText('Workstream goal'), {
      target: { value: 'Unsaved R1 Goal Draft' },
    });
    fireEvent.click(screen.getByRole('button', { name: /^Save$/ }));

    await waitFor(() =>
      expect(screen.getByRole('button', { name: 'Overwrite with My Draft' })).toBeDisabled()
    );
    expect(screen.getByPlaceholderText('Workstream goal')).toHaveValue('Unsaved R1 Goal Draft');
    expect(screen.getAllByRole('alert').some((el) => /detail offline 1/.test(el.textContent || ''))).toBe(true);

    // Reload Latest fails -> draft MUST stay open and preserved!
    fireEvent.click(screen.getByRole('button', { name: 'Reload Latest' }));
    await waitFor(() =>
      expect(screen.getAllByRole('alert').some((el) => /detail offline 2/.test(el.textContent || ''))).toBe(true)
    );
    expect(screen.getByPlaceholderText('Workstream goal')).toHaveValue('Unsaved R1 Goal Draft');
    expect(detailSpy).toHaveBeenCalledTimes(3);
  });

  it('preserves summary layer option and disables MemoryInspector Overwrite when 409 reload fails', async () => {
    const mem = makeMemory({ key: 'demo.r1-mem', title: 'R1 Memory', layer: 'summary', revision: 'r1' });
    vi.spyOn(api, 'getMemory')
      .mockResolvedValueOnce({ memory: mem, revision: 'r1', linked_assets: [], linked_skills: [] })
      .mockRejectedValueOnce(new Error('memory reload 503'));
    vi.spyOn(api, 'upsertMemory').mockRejectedValueOnce(
      new ApiError(409, 'revision_conflict', { error: 'revision_conflict' })
    );

    render(
      <MemoryInspector
        memoryKey="demo.r1-mem"
        onClose={vi.fn()}
        onOpenMemory={vi.fn()}
        onUpdated={vi.fn()}
      />
    );
    await waitFor(() => expect(screen.getByRole('button', { name: /Edit/i })).toBeInTheDocument());
    fireEvent.click(screen.getByRole('button', { name: /Edit/i }));

    // Loaded 'summary' layer MUST remain preserved in select options
    expect(screen.getByDisplayValue('summary')).toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: /^Save$/ }));
    await waitFor(() =>
      expect(screen.getByRole('button', { name: 'Overwrite with My Draft' })).toBeDisabled()
    );
    expect(screen.getAllByRole('alert').some((el) => /memory reload 503/.test(el.textContent || ''))).toBe(true);
  });

  it('clears Transcript session and Learning selection immediately on scopeGen change', async () => {
    const sess: TranscriptSessionSummary = {
      session_id: 'ses_scope_a',
      host: 'codex',
      cwd: '/demo',
      repo_root: '/demo',
      workstream_id: null,
      turn_count: 1,
      user_turn_count: 1,
      signal_count: 0,
      dreamed_up_to_turn: -1,
      first_ts: '2026-01-20T00:00:00Z',
      last_ts: '2026-01-20T00:01:00Z',
      purged: false,
      scope_id: 'project:demo-lab',
    };
    vi.spyOn(api, 'listTranscripts')
      .mockResolvedValueOnce({ sessions: [sess], total: 1 })
      .mockResolvedValueOnce({ sessions: [], total: 0 });
    vi.spyOn(api, 'getTranscriptSession').mockResolvedValue({ session: sess, turns: [] });

    const { result: tRes, rerender: tRerender } = renderHook(
      ({ scopeGen }) => useTranscriptsState(true, 0, scopeGen),
      { initialProps: { scopeGen: 0 } }
    );
    await waitFor(() => expect(tRes.current.selectedSession?.session_id).toBe('ses_scope_a'));

    tRerender({ scopeGen: 1 });
    await waitFor(() => expect(tRes.current.selectedSession).toBeNull());

    const lrn: LearningRecord = {
      id: 'lrn_scope_a',
      scope_id: 'project:demo-lab',
      external_dl_id: null,
      timestamp: '2026-01-20T00:00:00Z',
      source_workstream_id: null,
      source_slug: '',
      source_sections: '',
      learning_type: 'insight',
      pattern_key: '',
      summary: 'Scope A learning',
      details: '',
      why_reusable: '',
      suggested_targets: [],
      related_files: [],
      see_also: '',
      status: 'inbox',
      promoted_memory_ids: [],
    };
    vi.spyOn(api, 'listLearnings')
      .mockResolvedValueOnce({ learnings: [lrn], total: 1, status_counts: { inbox: 1 } })
      .mockResolvedValueOnce({ learnings: [], total: 0, status_counts: {} });
    const archiveSpy = vi.spyOn(api, 'archiveLearningsBatch').mockResolvedValue({
      ok: true,
      dry_run: false,
      matched_count: 0,
      archived_count: 0,
      archived_ids: [],
    });

    const { result: lRes, rerender: lRerender } = renderHook(
      ({ scopeGen }) => useLearningsState(true, 0, scopeGen),
      { initialProps: { scopeGen: 0 } }
    );
    await waitFor(() => expect(lRes.current.learnings).toHaveLength(1));
    act(() => { lRes.current.selection.toggleLearningSelection('lrn_scope_a'); });
    expect(lRes.current.selection.selectedLearningIds).toEqual(['lrn_scope_a']);

    lRerender({ scopeGen: 1 });
    await waitFor(() => expect(lRes.current.selection.selectedLearningIds).toEqual([]));
    await act(async () => { await lRes.current.selection.handleBatchArchiveSelected(); });
    expect(archiveSpy).not.toHaveBeenCalled();
  });
});
