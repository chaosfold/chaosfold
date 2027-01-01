import { describe, it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/react';
import { NowDashboard } from '../NowDashboard';
import { api } from '../../lib/api';
import type { AssetRecord, GraphOverviewResponse } from '../../types';
import {
  makeGraph,
  makeStatus,
  makeTodo,
  makeWorkstream,
  setupNowDashboardSpies,
  type NowDashboardSpies,
} from '../../test/nowDaily/nowFixtures';

describe('NowDashboard (SSE Preservation, Sorting, Grouping & Todo Modals)', () => {
  let spies: NowDashboardSpies;

  beforeEach(() => {
    vi.restoreAllMocks();
    spies = setupNowDashboardSpies();
  });

  it('preserves unsaved milestone draft and active filters across live SSE refreshTick bumps and deletes todos cleanly', async () => {
    const { rerender } = render(
      <NowDashboard
        status={makeStatus()}
        refreshTick={0}
        onNavigateTab={vi.fn()}
        onOpenWorkstream={vi.fn()}
        onOpenMemory={vi.fn()}
      />
    );

    await waitFor(() => {
      expect(screen.getByText('Next P2 task')).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: /Log note/i }));
    const milestoneInput = screen.getByPlaceholderText(/Log a milestone or decision/i);
    const wsSearch = screen.getByPlaceholderText(/Filter workstreams by title/);
    fireEvent.change(milestoneInput, { target: { value: 'Unsaved milestone draft' } });
    fireEvent.change(wsSearch, { target: { value: 'Alpha' } });
    fireEvent.click(screen.getAllByRole('button', { name: 'done' })[1]);
    expect(screen.getByText('Done P2 task')).toBeInTheDocument();
    fireEvent.click(screen.getAllByRole('button', { name: 'all' })[1]);

    spies.listTodosSpy.mockResolvedValueOnce({
      todos: [
        ...spies.sampleTodos,
        makeTodo({
          id: 't-sse-open-desc',
          title: 'Fresh SSE open task',
          description: 'Open expandable note',
          status: 'next',
          priority: 2,
        }),
        makeTodo({
          id: 't-sse-done',
          title: 'Fresh SSE done task',
          description: 'Rendered todo description',
          status: 'done',
          priority: 1,
        }),
      ],
    });
    rerender(
      <NowDashboard
        status={makeStatus()}
        refreshTick={1}
        onNavigateTab={vi.fn()}
        onOpenWorkstream={vi.fn()}
        onOpenMemory={vi.fn()}
      />
    );

    await waitFor(() => {
      expect(screen.getByText('Fresh SSE done task')).toBeInTheDocument();
    });
    // Descriptions are hidden by default and expand/collapse when clicked
    expect(screen.queryByText('Open expandable note')).not.toBeInTheDocument();
    expect(screen.queryByText('Rendered todo description')).not.toBeInTheDocument();
    fireEvent.click(screen.getByText('Fresh SSE open task'));
    expect(screen.getByText('Open expandable note')).toBeInTheDocument();
    fireEvent.click(screen.getByText('Fresh SSE open task'));
    expect(screen.queryByText('Open expandable note')).not.toBeInTheDocument();
    fireEvent.click(screen.getByText('Fresh SSE done task'));
    expect(screen.getByText('Rendered todo description')).toBeInTheDocument();
    expect(milestoneInput).toHaveValue('Unsaved milestone draft');
    expect(wsSearch).toHaveValue('Alpha');

    fireEvent.click(screen.getByRole('button', { name: 'Delete todo Cancelled P3 task' }));
    await waitFor(() => {
      expect(spies.manageTodoSpy).toHaveBeenCalledWith({
        action: 'delete',
        id: 't-cancelled',
        expected_revision: 'r6',
      });
    });
  });

  it('renders workstreams and todos immediately without waiting for slow graphOverview or listAssets, excludes skill bundles, and aborts in-flight fetches on unmount', async () => {
    let resolveGraph!: (v: GraphOverviewResponse) => void;
    let rejectAssets!: (err: Error) => void;
    const pendingGraph = new Promise<GraphOverviewResponse>((res) => {
      resolveGraph = res;
    });
    const pendingAssets = new Promise<{ assets: AssetRecord[] }>((_, rej) => {
      rejectAssets = rej;
    });

    spies.graphOverviewSpy.mockReturnValueOnce(pendingGraph);
    spies.listAssetsSpy.mockReturnValueOnce(pendingAssets);

    const { unmount } = render(
      <NowDashboard
        status={makeStatus()}
        refreshTick={0}
        onNavigateTab={vi.fn()}
        onOpenWorkstream={vi.fn()}
        onOpenMemory={vi.fn()}
      />
    );

    await waitFor(() => {
      expect(screen.getByText('Alpha Stream')).toBeInTheDocument();
      expect(screen.getByText('Next P2 task')).toBeInTheDocument();
    });

    expect(spies.listAssetsSpy).toHaveBeenCalledWith(
      { limit: 100, exclude_skills: true },
      expect.objectContaining({ signal: expect.any(AbortSignal) })
    );
    const capturedSignal = spies.listAssetsSpy.mock.calls[0]?.[1]?.signal as AbortSignal;
    expect(capturedSignal.aborted).toBe(false);

    unmount();
    expect(capturedSignal.aborted).toBe(true);

    resolveGraph(makeGraph({ analytics: 3 }));
    rejectAssets(new DOMException('The operation was aborted.', 'AbortError'));
    await Promise.resolve();
  });

  it('defaults todos to newest-first (Recent), toggles to Priority order, and preserves active sort across SSE refreshTick', async () => {
    const olderP1 = makeTodo({
      id: 't-old-p1',
      title: 'Older Urgent P1 Todo',
      priority: 1,
      status: 'inbox',
      created_at: '2026-01-27T08:00:00Z',
      updated_at: '2026-01-27T08:00:00Z',
    });
    const newerP2 = makeTodo({
      id: 't-new-p2',
      title: 'Newest Normal P2 Todo',
      priority: 2,
      status: 'inbox',
      created_at: '2026-01-29T08:00:00Z',
      updated_at: '2026-01-29T08:00:00Z',
    });
    spies.listTodosSpy.mockResolvedValue({ todos: [olderP1, newerP2] });

    const { rerender } = render(
      <NowDashboard
        status={makeStatus()}
        refreshTick={0}
        onNavigateTab={vi.fn()}
        onOpenWorkstream={vi.fn()}
        onOpenMemory={vi.fn()}
      />
    );

    await waitFor(() => {
      expect(screen.getByText('Newest Normal P2 Todo')).toBeInTheDocument();
    });

    const sortGroup = screen.getByRole('group', { name: 'Sort todos' });
    const recentBtn = Array.from(sortGroup.querySelectorAll('button')).find(
      (b) => b.textContent === 'Recent'
    )!;
    const prioBtn = Array.from(sortGroup.querySelectorAll('button')).find(
      (b) => b.textContent === 'Priority'
    )!;

    expect(recentBtn).toHaveAttribute('aria-pressed', 'true');
    expect(prioBtn).toHaveAttribute('aria-pressed', 'false');
    expect(
      screen
        .getByText('Newest Normal P2 Todo')
        .compareDocumentPosition(screen.getByText('Older Urgent P1 Todo')) &
        Node.DOCUMENT_POSITION_FOLLOWING
    ).toBeTruthy();

    fireEvent.click(prioBtn);
    expect(prioBtn).toHaveAttribute('aria-pressed', 'true');
    expect(recentBtn).toHaveAttribute('aria-pressed', 'false');
    expect(
      screen
        .getByText('Older Urgent P1 Todo')
        .compareDocumentPosition(screen.getByText('Newest Normal P2 Todo')) &
        Node.DOCUMENT_POSITION_FOLLOWING
    ).toBeTruthy();

    rerender(
      <NowDashboard
        status={makeStatus()}
        refreshTick={1}
        onNavigateTab={vi.fn()}
        onOpenWorkstream={vi.fn()}
        onOpenMemory={vi.fn()}
      />
    );
    await waitFor(() => {
      expect(spies.listTodosSpy).toHaveBeenCalledTimes(2);
    });
    expect(prioBtn).toHaveAttribute('aria-pressed', 'true');
    expect(
      screen
        .getByText('Older Urgent P1 Todo')
        .compareDocumentPosition(screen.getByText('Newest Normal P2 Todo')) &
        Node.DOCUMENT_POSITION_FOLLOWING
    ).toBeTruthy();

    fireEvent.click(recentBtn);
    expect(recentBtn).toHaveAttribute('aria-pressed', 'true');
    expect(
      screen
        .getByText('Newest Normal P2 Todo')
        .compareDocumentPosition(screen.getByText('Older Urgent P1 Todo')) &
        Node.DOCUMENT_POSITION_FOLLOWING
    ).toBeTruthy();
  });

  it('filters todos by exact tod_* ID without cluttering cards with raw IDs and preserves filter across SSE refreshTick', async () => {
    const targetTodo = makeTodo({
      id: 'tod_01DEMO00000000000000000001',
      title: 'checkout_api BatchFetch parallel read',
      workstream_id: 'ws-1',
    });
    const otherTodo = makeTodo({
      id: 'tod_01OTHER0000000000000000002',
      title: 'Rotate staging TLS certs',
      workstream_id: null,
    });
    spies.listTodosSpy.mockResolvedValue({ todos: [targetTodo, otherTodo] });

    const { rerender } = render(
      <NowDashboard
        status={makeStatus()}
        refreshTick={0}
        onNavigateTab={vi.fn()}
        onOpenWorkstream={vi.fn()}
        onOpenMemory={vi.fn()}
      />
    );

    await waitFor(() => {
      expect(screen.getByText('checkout_api BatchFetch parallel read')).toBeInTheDocument();
    });

    expect(screen.queryByText('tod_01DEMO00000000000000000001')).not.toBeInTheDocument();

    const filterInput = screen.getByLabelText('Filter todos');
    fireEvent.change(filterInput, { target: { value: 'tod_01DEMO00000000000000000001' } });
    expect(screen.getByText('checkout_api BatchFetch parallel read')).toBeInTheDocument();
    expect(screen.queryByText('Rotate staging TLS certs')).not.toBeInTheDocument();

    rerender(
      <NowDashboard
        status={makeStatus()}
        refreshTick={1}
        onNavigateTab={vi.fn()}
        onOpenWorkstream={vi.fn()}
        onOpenMemory={vi.fn()}
      />
    );
    await waitFor(() => {
      expect(spies.listTodosSpy).toHaveBeenCalledTimes(2);
    });
    expect(filterInput).toHaveValue('tod_01DEMO00000000000000000001');
    expect(screen.queryByText('Rotate staging TLS certs')).not.toBeInTheDocument();
  });

  it('toggles between Flat (default) and By Stream collapsible todo grouping and preserves state across SSE refreshTick', async () => {
    const linkedTodo = makeTodo({
      id: 'tod_group_ws',
      title: 'Linked stream task',
      workstream_id: 'ws-1',
    });
    const standaloneTodo = makeTodo({
      id: 'tod_group_lone',
      title: 'Standalone ops task',
      workstream_id: null,
    });
    spies.listTodosSpy.mockResolvedValue({ todos: [linkedTodo, standaloneTodo] });
    const onOpenWorkstream = vi.fn();

    const { rerender } = render(
      <NowDashboard
        status={makeStatus()}
        refreshTick={0}
        onNavigateTab={vi.fn()}
        onOpenWorkstream={onOpenWorkstream}
        onOpenMemory={vi.fn()}
      />
    );

    await waitFor(() => {
      expect(screen.getByText('Linked stream task')).toBeInTheDocument();
    });

    const groupBar = screen.getByRole('group', { name: 'Group todos' });
    const flatBtn = Array.from(groupBar.querySelectorAll('button')).find(
      (b) => b.textContent === 'Flat'
    )!;
    const byStreamBtn = Array.from(groupBar.querySelectorAll('button')).find(
      (b) => b.textContent === 'By Stream'
    )!;

    expect(flatBtn).toHaveAttribute('aria-pressed', 'true');
    expect(byStreamBtn).toHaveAttribute('aria-pressed', 'false');

    fireEvent.click(byStreamBtn);
    expect(byStreamBtn).toHaveAttribute('aria-pressed', 'true');
    expect(screen.getByText('Standalone')).toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: /alpha-stream →/i }));
    expect(onOpenWorkstream).toHaveBeenCalledWith('alpha-stream', 'overview');

    const standaloneToggle = screen.getByText('Standalone').closest('button')!;
    expect(standaloneToggle).toHaveAttribute('aria-expanded', 'true');
    fireEvent.click(standaloneToggle);
    expect(standaloneToggle).toHaveAttribute('aria-expanded', 'false');
    expect(screen.queryByText('Standalone ops task')).not.toBeInTheDocument();
    expect(screen.getByText('Linked stream task')).toBeInTheDocument();

    rerender(
      <NowDashboard
        status={makeStatus()}
        refreshTick={1}
        onNavigateTab={vi.fn()}
        onOpenWorkstream={onOpenWorkstream}
        onOpenMemory={vi.fn()}
      />
    );
    await waitFor(() => {
      expect(spies.listTodosSpy).toHaveBeenCalledTimes(2);
    });
    expect(byStreamBtn).toHaveAttribute('aria-pressed', 'true');
    expect(screen.queryByText('Standalone ops task')).not.toBeInTheDocument();

    fireEvent.click(flatBtn);
    expect(flatBtn).toHaveAttribute('aria-pressed', 'true');
    expect(screen.getByText('Standalone ops task')).toBeInTheDocument();
  });

  it('opens Todo Markdown document modal from Now summary preview, preserves it across SSE, and navigates to linked workstream', async () => {
    const onOpenWorkstream = vi.fn();
    const longMd =
      '# Now Todo Architecture\n\n' +
      'Detailed rationale for keeping inline todo cards concise while opening full Markdown docs on demand. '.repeat(
        3
      );
    vi.spyOn(api, 'listWorkstreams').mockResolvedValue({
      workstreams: [
        makeWorkstream({ id: 'ws_now_md', slug: 'now-md-stream', title: 'Now MD Stream' }),
      ],
    });
    const listTodosSpy = vi.spyOn(api, 'listTodos').mockResolvedValue({
      todos: [
        makeTodo({
          id: 'tod_now_md',
          workstream_id: 'ws_now_md',
          title: 'Review Memory Recall Spec',
          description: longMd,
        }),
        makeTodo({
          id: 'tod_now_unlinked',
          workstream_id: '',
          title: 'Standalone Markdown Task',
          description: '## Standalone Notes\nSimple standalone markdown.',
        }),
      ],
    });
    vi.spyOn(api, 'activity').mockResolvedValue({ items: [] });
    vi.spyOn(api, 'listAssets').mockResolvedValue({ assets: [] });

    const { rerender } = render(
      <NowDashboard
        status={makeStatus()}
        refreshTick={0}
        onNavigateTab={vi.fn()}
        onOpenWorkstream={onOpenWorkstream}
        onOpenMemory={vi.fn()}
      />
    );

    await waitFor(() => {
      expect(screen.getByText('Review Memory Recall Spec')).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: 'Review Memory Recall Spec' }));
    expect(screen.getByText('Summary preview')).toBeInTheDocument();

    fireEvent.click(
      screen.getByRole('button', { name: 'View markdown document for Review Memory Recall Spec' })
    );
    expect(
      screen.getByRole('dialog', { name: 'Todo document: Review Memory Recall Spec' })
    ).toBeInTheDocument();
    expect(screen.getByRole('heading', { name: 'Now Todo Architecture' })).toBeInTheDocument();

    rerender(
      <NowDashboard
        status={makeStatus()}
        refreshTick={1}
        onNavigateTab={vi.fn()}
        onOpenWorkstream={onOpenWorkstream}
        onOpenMemory={vi.fn()}
      />
    );
    await waitFor(() => {
      expect(listTodosSpy).toHaveBeenCalledTimes(2);
    });
    expect(
      screen.getByRole('dialog', { name: 'Todo document: Review Memory Recall Spec' })
    ).toBeInTheDocument();

    const dialog = screen.getByRole('dialog');
    const wsLink = Array.from(dialog.querySelectorAll('button')).find((b) =>
      b.textContent?.includes('now-md-stream')
    )!;
    fireEvent.click(wsLink);
    expect(onOpenWorkstream).toHaveBeenCalledWith('now-md-stream', 'overview');
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: 'Standalone Markdown Task' }));
    fireEvent.click(
      screen.getByRole('button', { name: 'View markdown document for Standalone Markdown Task' })
    );
    expect(screen.getByRole('heading', { name: 'Standalone Notes' })).toBeInTheDocument();
    // Inspect-only on Now: no Edit button inside modal or on TodoCard
    expect(
      screen.queryByRole('button', { name: 'Edit todo from document modal' })
    ).not.toBeInTheDocument();
    expect(
      screen.queryByRole('button', { name: /Edit todo /i })
    ).not.toBeInTheDocument();

    // Evicting the inspected todo via SSE closes modal cleanly and prevents ghost reopen
    listTodosSpy.mockResolvedValueOnce({ todos: [] });
    rerender(
      <NowDashboard
        status={makeStatus()}
        refreshTick={2}
        onNavigateTab={vi.fn()}
        onOpenWorkstream={onOpenWorkstream}
        onOpenMemory={vi.fn()}
      />
    );
    await waitFor(() => {
      expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
    });
    // If the todo later reappears, the cleared modalTodoId does NOT ghost-reopen
    listTodosSpy.mockResolvedValueOnce({
      todos: [
        makeTodo({
          id: 'tod_now_unlinked',
          workstream_id: '',
          title: 'Standalone Markdown Task',
          description: '## Standalone Notes\nSimple standalone markdown.',
        }),
      ],
    });
    rerender(
      <NowDashboard
        status={makeStatus()}
        refreshTick={3}
        onNavigateTab={vi.fn()}
        onOpenWorkstream={onOpenWorkstream}
        onOpenMemory={vi.fn()}
      />
    );
    await waitFor(() => {
      expect(screen.getByText('Standalone Markdown Task')).toBeInTheDocument();
    });
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
  });
});
