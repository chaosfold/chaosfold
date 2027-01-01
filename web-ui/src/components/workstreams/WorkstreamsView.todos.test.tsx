import { useLayoutEffect } from 'react';
import { describe, it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor, within } from '@testing-library/react';
import { WorkstreamsView } from '../WorkstreamsView';
import { api } from '../../lib/api';
import type { Todo } from '../../types';
import { makeSummary, makeWorkstream, makeTodo } from '../../test/workstreams/workstreamsFixtures';

describe('WorkstreamsView todos', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
    vi.spyOn(api, 'graphOverview').mockResolvedValue({
      init_keys: [],
      domain_counts: {},
      nodes: [],
      edges: [],
    });
  });

  it('manages linked todos (empty, add via button without Enter auto-submit, open-first sort, inline edit, delete, toggle done/next)', async () => {
    const ws = makeWorkstream({ id: 'ws-alpha', slug: 'alpha' });
    const todoNext = makeTodo({
      id: 't1',
      title: 'Pending Todo',
      status: 'next',
      priority: 2,
      updated_at: '2026-01-20T02:00:00Z',
    });
    const todoNextOlder = makeTodo({
      id: 't5',
      title: 'Older P2 Todo',
      status: 'next',
      priority: 2,
      updated_at: '2026-01-19T02:00:00Z',
    });
    const todoP1 = makeTodo({
      id: 't3',
      title: 'Urgent P1 Todo',
      description: 'Needs immediate attention',
      status: 'inbox',
      priority: 1,
      updated_at: '2026-01-20T01:00:00Z',
    });
    const todoDone = makeTodo({
      id: 't2',
      title: 'Completed Todo',
      status: 'done',
      priority: 0,
      attachments: undefined,
    });
    const todoDoneWithDesc = makeTodo({
      id: 't6',
      title: 'Completed Detailed Todo',
      description: 'Archived completion rationale',
      status: 'done',
      priority: 1,
    });
    const todoCancelled = makeTodo({
      id: 't4',
      title: 'Cancelled Todo',
      status: 'cancelled',
      priority: 1,
    });

    vi.spyOn(api, 'listWorkstreams').mockResolvedValue({
      workstreams: [makeSummary({ slug: 'alpha' })],
    });
    const detailSpy = vi
      .spyOn(api, 'getWorkstreamDetail')
      .mockResolvedValueOnce({
        workstream: ws,
        refs_total: 0,
        refs_preview: [],
        todos: [],
        learnings: [],
        learnings_total: 0,
        timeline: [],
      })
      .mockResolvedValue({
        workstream: ws,
        refs_total: 0,
        refs_preview: [],
        todos: [todoDone, todoDoneWithDesc, todoCancelled, todoNextOlder, todoNext, todoP1],
        learnings: [],
        learnings_total: 0,
        timeline: [],
      });
    const manageTodoSpy = vi.spyOn(api, 'manageTodo').mockResolvedValue({ todo: todoNext });

    const { rerender } = render(<WorkstreamsView refreshTick={0} onOpenMemory={vi.fn()} />);

    await waitFor(() => {
      expect(
        screen.getByText(
          /No todos linked yet — connected agents capture milestones and blockers automatically/i
        )
      ).toBeInTheDocument();
    });

    // Agent-First simplification: manual quick-todo composer and empty filter controls are omitted
    expect(screen.queryByPlaceholderText('Add todo for this workstream…')).not.toBeInTheDocument();
    expect(screen.queryByLabelText('Upload workstream todo image')).not.toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'Add' })).not.toBeInTheDocument();
    expect(screen.queryByLabelText('Filter workstream todos')).not.toBeInTheDocument();
    expect(
      screen.queryByRole('tablist', { name: 'Filter workstream todos by status' })
    ).not.toBeInTheDocument();

    // Refresh loads agent-tracked todos -> filters, sort, expand, toggle, edit, and delete work
    rerender(<WorkstreamsView refreshTick={1} onOpenMemory={vi.fn()} />);
    await waitFor(() => {
      expect(screen.getByText('Pending Todo')).toBeInTheDocument();
    });
    // Default filter is 'open' -> completed/cancelled todos are hidden by default, and descriptions are collapsed by default!
    expect(screen.queryByText('Completed Todo')).not.toBeInTheDocument();
    expect(screen.queryByText('Cancelled Todo')).not.toBeInTheDocument();
    expect(screen.queryByText('Needs immediate attention')).not.toBeInTheDocument();

    // Default todo sort is 'recent' (newest on top: Pending Todo @ 02:00 > Urgent P1 Todo @ 01:00)
    const wsSortGroup = screen.getByRole('group', { name: 'Sort workstream todos' });
    const wsRecentBtn = Array.from(wsSortGroup.querySelectorAll('button')).find((b) => b.textContent === 'Recent')!;
    const wsPrioBtn = Array.from(wsSortGroup.querySelectorAll('button')).find((b) => b.textContent === 'Priority')!;
    expect(wsRecentBtn).toHaveAttribute('aria-pressed', 'true');
    expect(
      screen.getByText('Pending Todo').compareDocumentPosition(screen.getByText('Urgent P1 Todo')) &
        Node.DOCUMENT_POSITION_FOLLOWING
    ).toBeTruthy();

    // Toggle to 'priority' -> Urgent P1 Todo precedes Pending Todo (P2)
    fireEvent.click(wsPrioBtn);
    expect(wsPrioBtn).toHaveAttribute('aria-pressed', 'true');
    expect(
      screen.getByText('Urgent P1 Todo').compareDocumentPosition(screen.getByText('Pending Todo')) &
        Node.DOCUMENT_POSITION_FOLLOWING
    ).toBeTruthy();

    // Toggle back to 'recent' -> Pending Todo returns above Urgent P1 Todo
    fireEvent.click(wsRecentBtn);
    expect(wsRecentBtn).toHaveAttribute('aria-pressed', 'true');
    expect(
      screen.getByText('Pending Todo').compareDocumentPosition(screen.getByText('Urgent P1 Todo')) &
        Node.DOCUMENT_POSITION_FOLLOWING
    ).toBeTruthy();

    // Clicking Todo item with description expands/collapses its details inline
    fireEvent.click(screen.getByText('Urgent P1 Todo'));
    expect(screen.getByText('Needs immediate attention')).toBeInTheDocument();
    fireEvent.click(screen.getByText('Urgent P1 Todo'));
    expect(screen.queryByText('Needs immediate attention')).not.toBeInTheDocument();

    // Status filter tabs: 'blocked' (empty filter message), 'done' (shows done + expandable done item), 'all' (open sorted before done)
    const wsFilterBar = screen.getByRole('tablist', { name: 'Filter workstream todos by status' });
    fireEvent.click(Array.from(wsFilterBar.querySelectorAll('button')).find((b) => b.textContent === 'blocked')!);
    expect(screen.getByText('No todos in this filter.')).toBeInTheDocument();

    fireEvent.click(Array.from(wsFilterBar.querySelectorAll('button')).find((b) => b.textContent === 'done')!);
    expect(screen.getByText('Completed Todo')).toHaveClass('line-through');
    fireEvent.click(screen.getByText('Completed Detailed Todo'));
    expect(screen.getByText('Archived completion rationale')).toBeInTheDocument();

    fireEvent.click(Array.from(wsFilterBar.querySelectorAll('button')).find((b) => b.textContent === 'all')!);
    // Open Todo MUST render above Completed Todo even if Completed Todo came first in raw payload
    expect(
      screen.getByText('Pending Todo').compareDocumentPosition(screen.getByText('Completed Todo')) &
        Node.DOCUMENT_POSITION_FOLLOWING
    ).toBeTruthy();

    const pendingToggle = screen.getByText('Pending Todo').parentElement!.previousElementSibling as HTMLButtonElement;
    fireEvent.click(pendingToggle);
    await waitFor(() => {
      expect(manageTodoSpy).toHaveBeenCalledWith({
        action: 'update',
        id: 't1',
        status: 'done',
        expected_revision: 't-rev-1',
      });
    });

    const doneToggle = screen.getByText('Completed Todo').parentElement!.previousElementSibling as HTMLButtonElement;
    fireEvent.click(doneToggle);
    await waitFor(() => {
      expect(manageTodoSpy).toHaveBeenCalledWith({
        action: 'update',
        id: 't2',
        status: 'next',
        expected_revision: 't-rev-1',
      });
    });

    // Inline Edit Todo (including undefined attachments fallback, empty-title guard, Cancel, image upload/paste/dedup/remove, Save) + Delete Todo
    fireEvent.click(screen.getByRole('button', { name: 'Edit todo Completed Todo' }));
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));

    fireEvent.click(screen.getByRole('button', { name: 'Edit todo Pending Todo' }));
    const editTitleInp = screen.getByLabelText('Edit todo title');
    fireEvent.change(editTitleInp, { target: { value: '   ' } });
    manageTodoSpy.mockClear();
    expect(screen.getByRole('button', { name: 'Save todo changes' })).toBeDisabled();
    expect(screen.getByText('Enter a title to save changes.')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Save todo changes' }));
    expect(manageTodoSpy).not.toHaveBeenCalled();

    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    expect(screen.queryByLabelText('Edit todo title')).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: 'Edit todo Pending Todo' }));
    const editAtt1 = {
      blob_file: 'e'.repeat(64) + '.png',
      filename: 'edit-1.png',
      mime_type: 'image/png',
      byte_size: 120,
    };
    const editAtt2 = {
      blob_file: 'f'.repeat(64) + '.png',
      filename: 'edit-2.png',
      mime_type: 'image/png',
      byte_size: 140,
    };
    vi.spyOn(api, 'uploadTodoImage')
      .mockResolvedValueOnce({ attachment: editAtt1 })
      .mockResolvedValueOnce({ attachment: editAtt1 })
      .mockResolvedValueOnce({ attachment: editAtt2 });
    const editImgInput = screen.getByLabelText('Upload edited todo image');
    const ef1 = new File([new Uint8Array([1])], 'edit-1.png', { type: 'image/png' });
    const ef2 = new File([new Uint8Array([2])], 'edit-2.png', { type: 'image/png' });
    fireEvent.change(editImgInput, { target: { files: [ef1] } });
    await waitFor(() => {
      expect(screen.getByText('edit-1.png')).toBeInTheDocument();
    });
    fireEvent.change(editImgInput, { target: { files: [ef1] } });
    fireEvent.paste(screen.getByLabelText('Edit todo title'), {
      clipboardData: { items: [{ type: 'image/png', getAsFile: () => ef2 }] },
    });
    await waitFor(() => {
      expect(screen.getByText('edit-2.png')).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: 'Remove edit-1.png' }));

    fireEvent.change(screen.getByLabelText('Edit todo title'), {
      target: { value: 'Renamed Pending Todo' },
    });
    fireEvent.change(screen.getByLabelText('Edit todo description'), {
      target: { value: 'Detailed note' },
    });
    fireEvent.change(screen.getByLabelText('Edit todo priority'), {
      target: { value: '1' },
    });
    fireEvent.click(screen.getByRole('button', { name: 'Save todo changes' }));
    await waitFor(() => {
      expect(manageTodoSpy).toHaveBeenCalledWith({
        action: 'update',
        id: 't1',
        title: 'Renamed Pending Todo',
        description: 'Detailed note',
        priority: 1,
        attachments: [editAtt2],
        expected_revision: 't-rev-1',
      });
    });

    fireEvent.click(screen.getByRole('button', { name: 'Delete todo Completed Todo' }));
    await waitFor(() => {
      expect(manageTodoSpy).toHaveBeenCalledWith({
        action: 'delete',
        id: 't2',
        expected_revision: 't-rev-1',
      });
    });
    expect(detailSpy.mock.calls.length).toBeGreaterThanOrEqual(6);
  });

  it('filters workstream todos by tod_* ID without cluttering cards with raw IDs, respects initialStatusFilter, preserves filter across SSE, and resets on workstream switch', async () => {
    const wsList = [
      makeSummary({ id: 'ws-a', slug: 'alpha', title: 'Alpha Stream' }),
      makeSummary({ id: 'ws-b', slug: 'beta', title: 'Beta Stream', status: 'completed' }),
    ];
    vi.spyOn(api, 'listWorkstreams').mockResolvedValue({ workstreams: wsList });
    vi.spyOn(api, 'graphOverview').mockResolvedValue({
      nodes: [],
      edges: [],
      init_keys: [],
      domain_counts: {},
      unreachable_count: 0,
    });
    const detailSpy = vi.spyOn(api, 'getWorkstreamDetail').mockImplementation(async (slug) => ({
      workstream: makeWorkstream({ id: `id-${slug}`, slug, title: slug }),
      refs_total: 0,
      refs_preview: [],
      todos:
        slug === 'alpha'
          ? [
              {
                id: 'tod_01DEMO00000000000000000001',
                scope_id: 'personal',
                workstream_id: 'ws-a',
                title: 'checkout_api BatchFetch read',
                description: '',
                status: 'open',
                priority: 1,
                due_at: null,
                source: 'agent',
                blocker_reason: '',
                tags: [],
                attachments: [],
                revision: 'r1',
                created_at: '2026-01-28T00:00:00Z',
                updated_at: '2026-01-29T00:00:00Z',
              },
              {
                id: 'tod_01OTHER0000000000000000009',
                scope_id: 'personal',
                workstream_id: 'ws-a',
                title: 'Secondary cleanup task',
                description: '',
                status: 'open',
                priority: 2,
                due_at: null,
                source: 'user',
                blocker_reason: '',
                tags: [],
                attachments: [],
                revision: 'r1',
                created_at: '2026-01-27T00:00:00Z',
                updated_at: '2026-01-27T00:00:00Z',
              },
            ]
          : [],
      learnings: [],
      learnings_total: 0,
      timeline: [],
    }));
    const onStatusFilterChange = vi.fn();

    const { rerender } = render(
      <WorkstreamsView
        initialStatusFilter="all"
        onStatusFilterChange={onStatusFilterChange}
        refreshTick={0}
        onOpenMemory={vi.fn()}
      />
    );

    await waitFor(() => {
      expect(screen.getByText('checkout_api BatchFetch read')).toBeInTheDocument();
    });
    expect(screen.getByLabelText('Filter workstreams by status')).toHaveValue('all');
    expect(screen.getByText('Beta Stream')).toBeInTheDocument();
    expect(screen.queryByText('tod_01DEMO00000000000000000001')).not.toBeInTheDocument();

    const input = screen.getByLabelText('Filter workstream todos');
    fireEvent.change(input, { target: { value: 'tod_01DEMO00000000000000000001' } });
    expect(screen.getByText('checkout_api BatchFetch read')).toBeInTheDocument();
    expect(screen.queryByText('Secondary cleanup task')).not.toBeInTheDocument();

    // Live SSE refreshTick preserves both workstream status filter and todo filter
    rerender(
      <WorkstreamsView
        initialStatusFilter="all"
        onStatusFilterChange={onStatusFilterChange}
        refreshTick={1}
        onOpenMemory={vi.fn()}
      />
    );
    await waitFor(() => {
      expect(detailSpy).toHaveBeenCalledTimes(2);
    });
    expect(input).toHaveValue('tod_01DEMO00000000000000000001');
    expect(screen.getByLabelText('Filter workstreams by status')).toHaveValue('all');

    // Explicit status change propagates to parent callback
    fireEvent.change(screen.getByLabelText('Filter workstreams by status'), {
      target: { value: 'done' },
    });
    expect(onStatusFilterChange).toHaveBeenCalledWith('done');
    fireEvent.change(screen.getByLabelText('Filter workstreams by status'), {
      target: { value: 'all' },
    });

    // Explicit workstream switch to 0-todo Beta Stream hides todo filters and resets search for Alpha
    fireEvent.click(screen.getByText('Beta Stream').closest('button')!);
    await waitFor(() => {
      expect(detailSpy).toHaveBeenCalledWith('beta');
      expect(screen.queryByLabelText('Filter workstream todos')).not.toBeInTheDocument();
    });
    fireEvent.click(screen.getByText('Alpha Stream').closest('button')!);
    await waitFor(() => {
      expect(screen.getByLabelText('Filter workstream todos')).toHaveValue('');
    });
  });

  it('reloads workstream sidebar when creating or reopening a todo auto-reopens a closed workstream', async () => {
    const wsList = [makeSummary({ id: 'ws-done', slug: 'closed-ws', title: 'Closed Stream', status: 'done' })];
    const listSpy = vi.spyOn(api, 'listWorkstreams').mockResolvedValue({ workstreams: wsList });
    vi.spyOn(api, 'graphOverview').mockResolvedValue({
      nodes: [],
      edges: [],
      init_keys: [],
      domain_counts: {},
      unreachable_count: 0,
    });
    vi.spyOn(api, 'getWorkstreamDetail').mockResolvedValue({
      workstream: makeWorkstream({ id: 'ws-done', slug: 'closed-ws', title: 'Closed Stream', status: 'done' }),
      refs_total: 0,
      refs_preview: [],
      todos: [
        {
          id: 'tod_closed_1',
          scope_id: 'personal',
          workstream_id: 'ws-done',
          title: 'Completed item',
          description: '',
          status: 'done',
          priority: 2,
          due_at: null,
          source: 'user',
          blocker_reason: '',
          tags: [],
          attachments: [],
          revision: 'r1',
          created_at: '2026-01-27T00:00:00Z',
          updated_at: '2026-01-27T00:00:00Z',
        },
      ],
      learnings: [],
      learnings_total: 0,
      timeline: [],
    });
    const manageTodoSpy = vi.spyOn(api, 'manageTodo').mockResolvedValue({
      todo: {
        id: 'tod_new_1',
        scope_id: 'personal',
        workstream_id: 'ws-done',
        title: 'Reopen trigger task',
        description: '',
        status: 'next',
        priority: 2,
        due_at: null,
        source: 'user',
        blocker_reason: '',
        tags: [],
        attachments: [],
        revision: 'r2',
        created_at: '2026-01-29T00:00:00Z',
        updated_at: '2026-01-29T00:00:00Z',
      },
      reopened_workstream: true,
    });

    render(<WorkstreamsView initialSlug="closed-ws" refreshTick={0} onOpenMemory={vi.fn()} />);

    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Closed Stream' })).toBeInTheDocument();
    });
    const initialListCalls = listSpy.mock.calls.length;

    // Switching workstream todo tab to `done` and reopening a done todo reloads sidebar list
    const wsTodoTabs = screen.getByRole('tablist', { name: 'Filter workstream todos by status' });
    fireEvent.click(Array.from(wsTodoTabs.querySelectorAll('button')).find((b) => b.textContent === 'done')!);
    const row = screen.getByText('Completed item').closest('.rounded-lg')!;
    fireEvent.click(row.querySelectorAll('button')[0]);
    await waitFor(() => {
      expect(manageTodoSpy).toHaveBeenLastCalledWith({
        action: 'update',
        id: 'tod_closed_1',
        status: 'next',
        expected_revision: 'r1',
      });
      expect(listSpy).toHaveBeenCalledTimes(initialListCalls + 1);
    });
  });

  it('resets wsStatusFilter synchronously on Frame 1 across scopeGen transitions without bleed', async () => {
    vi.spyOn(api, 'listWorkstreams').mockResolvedValue({
      workstreams: [
        makeSummary({ id: 'ws-act', slug: 'ws-active', title: 'Active Stream', status: 'active' }),
        makeSummary({ id: 'ws-don', slug: 'ws-done', title: 'Done Stream', status: 'done' }),
      ],
    });
    vi.spyOn(api, 'graphOverview').mockResolvedValue({
      nodes: [],
      edges: [],
      init_keys: [],
      domain_counts: {},
    });
    vi.spyOn(api, 'getWorkstreamDetail').mockResolvedValue({
      workstream: makeWorkstream({ id: 'ws-act', slug: 'ws-active', title: 'Active Stream' }),
      refs_total: 0,
      refs_preview: [],
      todos: [],
      learnings: [],
      learnings_total: 0,
      timeline: [],
    });

    const observedLayoutSelectValues: Array<{ scopeGen: number; value: string | null }> = [];
    function Frame1Probe({
      scopeGen,
      initialStatusFilter,
    }: {
      scopeGen: number;
      initialStatusFilter: 'active' | 'done' | 'all';
    }) {
      useLayoutEffect(() => {
        const sel = document.querySelector(
          'select[aria-label="Filter workstreams by status"]'
        ) as HTMLSelectElement | null;
        observedLayoutSelectValues.push({ scopeGen, value: sel?.value ?? null });
      }, [scopeGen, initialStatusFilter]);
      return (
        <WorkstreamsView
          refreshTick={0}
          scopeGen={scopeGen}
          initialStatusFilter={initialStatusFilter}
          onOpenMemory={vi.fn()}
        />
      );
    }

    const { rerender } = render(<Frame1Probe scopeGen={0} initialStatusFilter="active" />);
    const sidebar = document.querySelector('aside')!;
    await waitFor(() => {
      expect(within(sidebar).getByText('Active Stream')).toBeInTheDocument();
    });

    // Mutate local wsStatusFilter to 'done'
    fireEvent.change(screen.getByLabelText('Filter workstreams by status'), {
      target: { value: 'done' },
    });
    expect(screen.getByLabelText('Filter workstreams by status')).toHaveValue('done');
    expect(within(sidebar).getByText('Done Stream')).toBeInTheDocument();

    // 1. Standard scope switch (0 -> 1) resets local 'done' -> route 'active' synchronously on Frame 1
    rerender(<Frame1Probe scopeGen={1} initialStatusFilter="active" />);
    expect(observedLayoutSelectValues.find((x) => x.scopeGen === 1)).toEqual({
      scopeGen: 1,
      value: 'active',
    });
    await waitFor(() => {
      expect(screen.getByLabelText('Filter workstreams by status')).toHaveValue('active');
      expect(within(sidebar).getByText('Active Stream')).toBeInTheDocument();
    });

    // 2. Cross-scope popstate restoration to destination 'done' (1 -> 2) MUST observe 'done' on Frame 1
    // (proving wsStatusFilter uses destination initialStatusFilter, not hardcoded 'active')
    rerender(<Frame1Probe scopeGen={2} initialStatusFilter="done" />);
    expect(observedLayoutSelectValues.find((x) => x.scopeGen === 2)).toEqual({
      scopeGen: 2,
      value: 'done',
    });
    await waitFor(() => {
      expect(screen.getByLabelText('Filter workstreams by status')).toHaveValue('done');
      expect(within(sidebar).getByText('Done Stream')).toBeInTheDocument();
    });

    // 3. Cross-scope popstate to 'all' (2 -> 3) then back to 'active' (3 -> 4, A->B->A cycle)
    rerender(<Frame1Probe scopeGen={3} initialStatusFilter="all" />);
    expect(observedLayoutSelectValues.find((x) => x.scopeGen === 3)).toEqual({
      scopeGen: 3,
      value: 'all',
    });
    await waitFor(() => {
      expect(screen.getByLabelText('Filter workstreams by status')).toHaveValue('all');
      expect(within(sidebar).getByText('Active Stream')).toBeInTheDocument();
      expect(within(sidebar).getByText('Done Stream')).toBeInTheDocument();
    });

    rerender(<Frame1Probe scopeGen={4} initialStatusFilter="active" />);
    expect(observedLayoutSelectValues.find((x) => x.scopeGen === 4)).toEqual({
      scopeGen: 4,
      value: 'active',
    });
    await waitFor(() => {
      expect(screen.getByLabelText('Filter workstreams by status')).toHaveValue('active');
      expect(within(sidebar).getByText('Active Stream')).toBeInTheDocument();
      expect(within(sidebar).queryByText('Done Stream')).not.toBeInTheDocument();
    });
  });
});
