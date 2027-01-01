import { act, fireEvent, render, renderHook, screen, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { api, ApiError, setActiveSpace } from '../../lib/api';
import * as clipboard from '../../lib/clipboard';
import { makeGraph, makeStatus, makeTodo, makeWorkstream } from '../../test/nowDaily/nowFixtures';
import type { ActivityItem, Todo, WorkstreamSummary } from '../../types';
import { NowDashboard } from '../NowDashboard';
import { RecentActivitySection } from './RecentActivitySection';
import { useNowDashboardData } from './useNowDashboardData';
import { resolveEffectiveTodoTitle } from '../modals/todoSummary';

function makeActivity(id: string, title: string): ActivityItem {
  return {
    id,
    source_type: 'timeline',
    kind: 'timeline',
    title,
    summary: '',
    entity_ref: id,
    workstream_slug: '',
    status: '',
    timestamp: '2026-02-12T10:00:00Z',
  };
}

describe('NowDashboard Agent-First Onboarding, Inline Priority Triage & Scope Reset', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
    setActiveSpace('default');
  });

  it('resolves effective todo title fallbacks cleanly', () => {
    const att = {
      blob_file: 'c'.repeat(64) + '.png',
      filename: 'screenshot.png',
      mime_type: 'image/png',
      byte_size: 128,
    };
    const blankNameAtt = {
      blob_file: 'd'.repeat(64) + '.png',
      filename: '   ',
      mime_type: 'image/png',
      byte_size: 64,
    };
    expect(resolveEffectiveTodoTitle('', [])).toBe('');
    expect(resolveEffectiveTodoTitle('   ', [blankNameAtt])).toBe('');
    expect(resolveEffectiveTodoTitle('   ', [blankNameAtt, att])).toBe('screenshot.png');
    expect(resolveEffectiveTodoTitle('  Check metrics  ', [att])).toBe('Check metrics');
  });

  it('gates Agent-First onboarding cards strictly on loaded && !loadFailed && totalCount === 0 with clipboard feedback', async () => {
    let resolveWs!: (v: { workstreams: WorkstreamSummary[] }) => void;
    let resolveTodos!: (v: { todos: Todo[] }) => void;
    vi.spyOn(api, 'listWorkstreams')
      .mockImplementationOnce(() => new Promise((r) => { resolveWs = r; }))
      .mockRejectedValueOnce(new Error('WS 503'));
    vi.spyOn(api, 'listTodos')
      .mockImplementationOnce(() => new Promise((r) => { resolveTodos = r; }))
      .mockRejectedValueOnce(new Error('Todos 503'));
    vi.spyOn(api, 'activity').mockResolvedValue({ items: [] });
    vi.spyOn(api, 'listDaily').mockResolvedValue({
      from_date: '2026-02-01',
      to_date: '2026-02-14',
      tz_offset_minutes: 0,
      days: [],
    });
    vi.spyOn(api, 'graphOverview').mockResolvedValue(makeGraph());
    vi.spyOn(api, 'listAssets').mockResolvedValue({ assets: [] });

    const copySpy = vi
      .spyOn(clipboard, 'copyTextWithFallback')
      .mockResolvedValueOnce(true)
      .mockResolvedValueOnce(false);

    const { rerender } = render(
      <NowDashboard
        status={null}
        refreshTick={0}
        scopeGen={0}
        onNavigateTab={vi.fn()}
        onOpenWorkstream={vi.fn()}
        onOpenMemory={vi.fn()}
      />
    );

    // While loading, NEVER show Agent-First empty onboarding cards or dishonest 0 header counts
    expect(screen.getByText('Loading workstreams…')).toBeInTheDocument();
    expect(screen.getByText('Loading todos…')).toBeInTheDocument();
    expect(screen.getByText('View all — →')).toBeInTheDocument();
    expect(screen.getByText('— open')).toBeInTheDocument();
    expect(screen.queryByText('Agent-First Workstreams')).not.toBeInTheDocument();
    expect(screen.queryByText('Agent-First Todo Inbox')).not.toBeInTheDocument();

    await act(async () => {
      resolveWs({ workstreams: [] });
      resolveTodos({ todos: [] });
    });

    await waitFor(() => {
      expect(screen.getByText('Agent-First Workstreams')).toBeInTheDocument();
      expect(screen.getByText('Agent-First Todo Inbox')).toBeInTheDocument();
    });
    // status === null (unknown/pending) does NOT show `chaosfold install` hint
    expect(screen.queryByText(/No active host sessions yet/)).not.toBeInTheDocument();

    // Known status with 0 active sessions shows `chaosfold install` hint
    rerender(
      <NowDashboard
        status={makeStatus({ active_sessions: [] })}
        refreshTick={0}
        scopeGen={0}
        onNavigateTab={vi.fn()}
        onOpenWorkstream={vi.fn()}
        onOpenMemory={vi.fn()}
      />
    );
    expect(screen.getByText(/No active host sessions yet/)).toBeInTheDocument();
    expect(screen.getAllByText('chaosfold install').length).toBeGreaterThanOrEqual(2);

    // Copy Todo prompt succeeds
    fireEvent.click(
      screen.getByRole('button', { name: /Copy prompt: "Record this plan as a Chaosfold todo"/ })
    );
    await waitFor(() => {
      expect(copySpy).toHaveBeenCalledWith('Record this plan as a Chaosfold todo');
      expect(screen.getByRole('button', { name: 'Copied prompt' })).toBeInTheDocument();
    });

    // Copy Workstream prompt fails -> surfaces inline role="alert"
    fireEvent.click(
      screen.getByRole('button', { name: /Copy agent prompt to start a workstream/ })
    );
    await waitFor(() => {
      expect(screen.getByRole('alert')).toHaveTextContent('Could not copy prompt to clipboard.');
    });

    // When active sessions exist, hide `chaosfold install` hint
    rerender(
      <NowDashboard
        status={makeStatus()}
        refreshTick={0}
        scopeGen={0}
        onNavigateTab={vi.fn()}
        onOpenWorkstream={vi.fn()}
        onOpenMemory={vi.fn()}
      />
    );
    expect(screen.queryByText(/No active host sessions yet/)).not.toBeInTheDocument();

    // On scope switch where loads fail, NEVER show onboarding cards
    rerender(
      <NowDashboard
        status={null}
        refreshTick={1}
        scopeGen={1}
        onNavigateTab={vi.fn()}
        onOpenWorkstream={vi.fn()}
        onOpenMemory={vi.fn()}
      />
    );
    await waitFor(() => {
      expect(screen.getByText('Unable to load workstreams.')).toBeInTheDocument();
      expect(screen.getByText('Unable to load Todos')).toBeInTheDocument();
    });
    expect(screen.queryByText('Agent-First Workstreams')).not.toBeInTheDocument();
    expect(screen.queryByText('Agent-First Todo Inbox')).not.toBeInTheDocument();
  });

  it('shares a single per-todo lock across inline priority triage, cycle, and delete, and resets RecentActivitySection on scopeGen', async () => {
    const todo = makeTodo({
      id: 'tod_lock',
      title: 'Lock Guarded Task',
      status: 'blocked',
      blocker_reason: 'Waiting for signoff',
      priority: 2,
      revision: 'r1',
    });
    const customPrioTodo = makeTodo({
      id: 'tod_custom_p',
      title: 'Custom Priority Task',
      description: '',
      status: 'next',
      priority: 5,
      revision: 'r2',
    });
    vi.spyOn(api, 'listWorkstreams').mockResolvedValue({ workstreams: [] });
    vi.spyOn(api, 'listTodos').mockResolvedValue({ todos: [todo, customPrioTodo] });
    vi.spyOn(api, 'activity').mockResolvedValue({ items: [] });
    vi.spyOn(api, 'listDaily').mockResolvedValue({
      from_date: '2026-02-01',
      to_date: '2026-02-14',
      tz_offset_minutes: 0,
      days: [],
    });
    vi.spyOn(api, 'graphOverview').mockResolvedValue(makeGraph());
    vi.spyOn(api, 'listAssets').mockResolvedValue({ assets: [] });

    let rejectPriority!: (err: unknown) => void;
    const manageSpy = vi.spyOn(api, 'manageTodo').mockImplementationOnce(
      () => new Promise((_, rej) => { rejectPriority = rej; })
    );

    const { rerender } = render(
      <NowDashboard
        status={makeStatus()}
        refreshTick={0}
        scopeGen={0}
        onNavigateTab={vi.fn()}
        onOpenWorkstream={vi.fn()}
        onOpenMemory={vi.fn()}
      />
    );
    await waitFor(() =>
      expect(screen.getAllByText('Lock Guarded Task').length).toBeGreaterThan(0)
    );

    const prioSelect = screen.getByLabelText('Priority for Lock Guarded Task') as HTMLSelectElement;
    const customSelect = screen.getByLabelText('Priority for Custom Priority Task') as HTMLSelectElement;
    expect(prioSelect.value).toBe('2');
    expect(customSelect.value).toBe('5');

    // Trigger priority update -> all controls on that todo (including AttentionStrip Unblock!) lock immediately
    fireEvent.change(prioSelect, { target: { value: '0' } });
    expect(manageSpy).toHaveBeenCalledTimes(1);
    expect(manageSpy).toHaveBeenCalledWith({
      action: 'update',
      id: 'tod_lock',
      priority: 0,
      expected_revision: 'r1',
    });
    expect(prioSelect).toBeDisabled();
    expect(screen.getByRole('button', { name: 'Delete todo Lock Guarded Task' })).toBeDisabled();
    expect(screen.getByTitle('Status: blocked (click to advance)')).toBeDisabled();
    expect(screen.getByRole('button', { name: 'Unblock' })).toBeDisabled();

    // Concurrent delete & unblock clicks while priority update is in flight MUST be ignored
    fireEvent.click(screen.getByRole('button', { name: 'Delete todo Lock Guarded Task' }));
    fireEvent.click(screen.getByRole('button', { name: 'Unblock' }));
    expect(manageSpy).toHaveBeenCalledTimes(1);

    // Title-only todo (empty description) still opens inspect-only TodoDetailModal on click
    fireEvent.click(screen.getByRole('button', { name: 'Custom Priority Task' }));
    expect(
      screen.getByRole('dialog', { name: 'Todo document: Custom Priority Task' })
    ).toBeInTheDocument();
    expect(
      screen.queryByRole('button', { name: 'Edit todo from document modal' })
    ).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Close todo document' }));
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();

    // 409 conflict surfaces role="alert" banner and unlocks the todo controls
    await act(async () => {
      rejectPriority(new ApiError(409, 'Revision mismatch', { error: 'revision_conflict' }));
    });
    await waitFor(() => {
      expect(screen.getByRole('alert')).toHaveTextContent(/409 Conflict/);
      expect(prioSelect).not.toBeDisabled();
    });

    // S7a_03: RecentActivitySection unsaved milestone draft and open composer reset cleanly on scopeGen bump
    fireEvent.click(screen.getByRole('button', { name: /Log note/i }));
    const milestoneInput = screen.getByPlaceholderText(/Log a milestone/i) as HTMLInputElement;
    fireEvent.change(milestoneInput, { target: { value: 'Unsaved Scope A Milestone' } });
    expect(milestoneInput.value).toBe('Unsaved Scope A Milestone');
    rerender(
      <NowDashboard
        status={makeStatus()}
        refreshTick={1}
        scopeGen={1}
        onNavigateTab={vi.fn()}
        onOpenWorkstream={vi.fn()}
        onOpenMemory={vi.fn()}
      />
    );
    await waitFor(() => {
      expect(screen.queryByPlaceholderText(/Log a milestone/i)).not.toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: /Log note/i }));
    expect((screen.getByPlaceholderText(/Log a milestone/i) as HTMLInputElement).value).toBe('');
  });
});

describe('useNowDashboardData (R12-P2-15 latest-request & space guards)', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
    setActiveSpace('default');
  });

  it('drops stale SSE execution response when manual loadExecution supersedes it and blocks cross-space writes', async () => {
    let resolveSseWs!: (val: { workstreams: WorkstreamSummary[] }) => void;
    let resolveSseTodos!: (val: { todos: Todo[] }) => void;
    let resolveManualAct!: (val: { items: ActivityItem[] }) => void;

    vi.spyOn(api, 'listWorkstreams')
      .mockImplementationOnce(
        () =>
          new Promise((resolve) => {
            resolveSseWs = resolve;
          })
      )
      .mockResolvedValueOnce({
        workstreams: [makeWorkstream({ id: 'ws_fresh', slug: 'fresh-ws' })],
      });

    vi.spyOn(api, 'listTodos')
      .mockImplementationOnce(
        () =>
          new Promise((resolve) => {
            resolveSseTodos = resolve;
          })
      )
      .mockResolvedValueOnce({
        todos: [makeTodo({ id: 'tod_fresh', title: 'Fresh Todo' })],
      });

    vi.spyOn(api, 'activity')
      .mockResolvedValueOnce({ items: [makeActivity('a1', 'Initial')] })
      .mockImplementationOnce(
        () =>
          new Promise((resolve) => {
            resolveManualAct = resolve;
          })
      );
    vi.spyOn(api, 'listDaily').mockResolvedValue({
      from_date: '2026-02-01',
      to_date: '2026-02-14',
      tz_offset_minutes: 0,
      days: [],
    });
    vi.spyOn(api, 'graphOverview').mockResolvedValue(makeGraph());
    vi.spyOn(api, 'listAssets').mockResolvedValue({ assets: [] });

    const { result } = renderHook(() => useNowDashboardData(0));

    // Manual loadExecution supersedes the still-pending initial SSE fetch
    await act(async () => {
      await result.current.loadExecution();
    });
    expect(result.current.todos.map((t) => t.title)).toEqual(['Fresh Todo']);
    expect(result.current.workstreams.map((w) => w.slug)).toEqual(['fresh-ws']);

    // Stale SSE fetch resolves AFTER manual loadExecution -> MUST be dropped!
    await act(async () => {
      resolveSseWs({ workstreams: [makeWorkstream({ id: 'ws_stale', slug: 'stale-ws' })] });
      resolveSseTodos({ todos: [makeTodo({ id: 'tod_stale', title: 'Stale Todo' })] });
      await Promise.resolve();
    });
    expect(result.current.todos.map((t) => t.title)).toEqual(['Fresh Todo']);
    expect(result.current.workstreams.map((w) => w.slug)).toEqual(['fresh-ws']);

    // Manual reloadActivity in flight when space switches -> MUST be dropped!
    let actPromise!: Promise<void>;
    act(() => {
      actPromise = result.current.reloadActivity();
    });
    setActiveSpace('team-alpha');
    await act(async () => {
      resolveManualAct({ items: [makeActivity('a_wrong_space', 'Wrong Space Activity')] });
      await actPromise;
    });
    expect(result.current.activity.map((a) => a.id)).not.toContain('a_wrong_space');
  });

  it('preserves newer milestone draft edits when an in-flight milestone submit completes', async () => {
    let resolveSubmit!: () => void;
    const onLogMilestone = vi.fn(
      () =>
        new Promise<void>((resolve) => {
          resolveSubmit = resolve;
        })
    );
    render(
      <RecentActivitySection
        activity={[]}
        activeWorkstreams={[]}
        onLogMilestone={onLogMilestone}
        onOpenMemory={vi.fn()}
        onOpenWorkstream={vi.fn()}
      />
    );
    fireEvent.click(screen.getByRole('button', { name: /Log note/i }));
    const input = screen.getByPlaceholderText(/Log a milestone/i) as HTMLInputElement;
    fireEvent.change(input, { target: { value: 'First milestone' } });
    fireEvent.keyDown(input, { key: 'Enter' });
    await waitFor(() => expect(onLogMilestone).toHaveBeenCalledWith('First milestone', ''));

    // User begins typing a second milestone while the first request is still in-flight
    fireEvent.change(input, { target: { value: 'Second milestone draft' } });
    await act(async () => {
      resolveSubmit();
      await Promise.resolve();
    });
    expect(input.value).toBe('Second milestone draft');
  });

  it('prevents duplicate milestone posts on rapid double-Enter and surfaces POST errors without losing input (P2-06)', async () => {
    let rejectFirst!: (err: Error) => void;
    const onLogMilestone = vi
      .fn()
      .mockImplementationOnce(
        () =>
          new Promise<void>((_resolve, reject) => {
            rejectFirst = reject;
          })
      )
      .mockResolvedValueOnce(undefined);

    render(
      <RecentActivitySection
        activity={[]}
        activeWorkstreams={[]}
        onLogMilestone={onLogMilestone}
        onOpenMemory={vi.fn()}
        onOpenWorkstream={vi.fn()}
      />
    );
    fireEvent.click(screen.getByRole('button', { name: /Log note/i }));
    const input = screen.getByPlaceholderText(/Log a milestone/i) as HTMLInputElement;
    const button = screen.getByRole('button', { name: /^Log$/i });

    fireEvent.change(input, { target: { value: 'Shipped gate CAS' } });
    fireEvent.keyDown(input, { key: 'Enter' });
    fireEvent.keyDown(input, { key: 'Enter' });
    fireEvent.click(button);

    expect(onLogMilestone).toHaveBeenCalledTimes(1);
    expect(button).toBeDisabled();

    // POST rejects -> preserves draft text and surfaces inline error
    await act(async () => {
      rejectFirst(new Error('POST milestone failed'));
      await Promise.resolve();
    });
    await waitFor(() => expect(screen.getByRole('alert')).toHaveTextContent('POST milestone failed'));
    expect(input.value).toBe('Shipped gate CAS');
    expect(button).not.toBeDisabled();

    // Retry succeeds -> clears draft text and clears alert
    fireEvent.click(button);
    await waitFor(() => expect(onLogMilestone).toHaveBeenCalledTimes(2));
    await waitFor(() => expect(input.value).toBe(''));
    expect(screen.queryByRole('alert')).toBeNull();
  });

  it('S7_13: clears stale workstream selection in RecentActivitySection when workstream completes', async () => {
    const wsActive = makeWorkstream({ id: 'ws_live', slug: 'live-ws', status: 'active' });
    const onLogMilestone = vi.fn().mockResolvedValue(undefined);

    const actRender = render(
      <RecentActivitySection
        activity={[]}
        activeWorkstreams={[wsActive]}
        onLogMilestone={onLogMilestone}
        onOpenMemory={vi.fn()}
        onOpenWorkstream={vi.fn()}
      />
    );
    fireEvent.click(screen.getByRole('button', { name: /Log note/i }));
    fireEvent.change(screen.getByLabelText('Milestone workstream'), { target: { value: 'ws_live' } });
    fireEvent.change(screen.getByPlaceholderText(/Log a milestone/i), {
      target: { value: 'Milestone after WS done' },
    });
    actRender.rerender(
      <RecentActivitySection
        activity={[]}
        activeWorkstreams={[]}
        onLogMilestone={onLogMilestone}
        onOpenMemory={vi.fn()}
        onOpenWorkstream={vi.fn()}
      />
    );
    fireEvent.click(screen.getByRole('button', { name: /^Log$/i }));
    await waitFor(() => {
      expect(onLogMilestone).toHaveBeenCalledWith('Milestone after WS done', '');
    });
  });
});
