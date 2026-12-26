import { act, fireEvent, render, renderHook, screen, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { api, setActiveSpace } from '../../lib/api';
import { makeGraph, makeTodo, makeWorkstream } from '../../test/nowDaily/nowFixtures';
import type { ActivityItem, Todo, WorkstreamSummary } from '../../types';
import { RecentActivitySection } from './RecentActivitySection';
import { TodoComposer } from './TodoComposer';
import { useNowDashboardData } from './useNowDashboardData';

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

describe('TodoComposer (R12-P2-10 double-submit & draft guard)', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
    setActiveSpace('default');
  });

  it('prevents duplicate creation while in flight and preserves newer draft edits', async () => {
    let resolveCreate!: () => void;
    const onCreateTodo = vi.fn(
      () =>
        new Promise<void>((resolve) => {
          resolveCreate = resolve;
        })
    );

    render(<TodoComposer activeWorkstreams={[]} onCreateTodo={onCreateTodo} />);
    const input = screen.getByPlaceholderText(/Add an actionable next step/i);
    const button = screen.getByRole('button', { name: /Add Todo/i });

    fireEvent.change(input, { target: { value: 'First task' } });
    fireEvent.click(button);
    fireEvent.click(button);

    expect(onCreateTodo).toHaveBeenCalledTimes(1);
    expect(button).toBeDisabled();

    // User immediately starts typing the next task while create #1 is still in flight
    fireEvent.change(input, { target: { value: 'Second task typed mid-flight' } });

    await act(async () => {
      resolveCreate();
    });

    await waitFor(() => expect(button).not.toBeDisabled());
    expect((input as HTMLInputElement).value).toBe('Second task typed mid-flight');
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
    const input = screen.getByPlaceholderText(/Log a milestone/i) as HTMLInputElement;
    const button = screen.getByRole('button', { name: /Log/i });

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
});
