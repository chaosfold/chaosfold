import { describe, it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor, within } from '@testing-library/react';
import { NowDashboard } from './NowDashboard';
import { api } from '../lib/api';
import {
  makeGraph,
  makeStatus,
  makeTodo,
  makeWorkstream,
  setupNowDashboardSpies,
  type NowDashboardSpies,
} from '../test/nowDaily/nowFixtures';

describe('NowDashboard (Execution Cockpit)', () => {
  let spies: NowDashboardSpies;

  beforeEach(() => {
    vi.restoreAllMocks();
    spies = setupNowDashboardSpies();
  });

  it('renders human-only attention strip, workstream stage progress cards, filters, search, and autopilot footer', async () => {
    const onNavigateTab = vi.fn();
    const onOpenWorkstream = vi.fn();
    const onOpenMemory = vi.fn();

    render(
      <NowDashboard
        status={makeStatus()}
        refreshTick={0}
        onNavigateTab={onNavigateTab}
        onOpenWorkstream={onOpenWorkstream}
        onOpenMemory={onOpenMemory}
      />
    );

    await waitFor(() => {
      expect(screen.getByText('Alpha Stream')).toBeInTheDocument();
    });

    // Header & human-only Needs Your Decision (2 blocked todos + 2 blocked workstreams = 4)
    expect(screen.getByText('/Users/dev/.chaosfold')).toBeInTheDocument();
    expect(screen.getByText('workstation-1')).toBeInTheDocument();
    expect(screen.getByText('rep_1234567890…')).toBeInTheDocument();
    expect(screen.getByText('Needs Your Decision (4)')).toBeInTheDocument();
    expect(screen.getByText('2 blocked todos')).toBeInTheDocument();
    expect(screen.getByText('2 blocked workstreams')).toBeInTheDocument();
    expect(screen.queryByText('P1 urgent')).not.toBeInTheDocument();
    expect(screen.queryByRole('button', { name: /P1 urgent/i })).not.toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'Advance' })).not.toBeInTheDocument();

    // Unblock button inside attention strip clears blocker_reason
    fireEvent.click(screen.getAllByRole('button', { name: 'Unblock' })[0]);
    await waitFor(() =>
      expect(spies.manageTodoSpy).toHaveBeenCalledWith({
        action: 'update',
        id: 't-blocked',
        status: 'in_progress',
        blocker_reason: '',
        expected_revision: 'r4',
      })
    );

    // Click blocked workstream card in attention strip
    expect(screen.getByText('2 blocked todo(s)')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: /Blocked Stream.*Need S3 credentials/ }));
    expect(onOpenWorkstream).toHaveBeenCalledWith('blocked-stream', 'overview');

    // Attention strip filter jumps
    fireEvent.click(screen.getByText('2 blocked todos'));
    expect(screen.queryByText('Next P2 task')).not.toBeInTheDocument();
    const statusTablist = screen.getByRole('tablist', { name: 'Filter todos by status' });
    fireEvent.click(statusTablist.querySelector('button')!);
    expect(screen.getByText('Next P2 task')).toBeInTheDocument();
    fireEvent.click(screen.getByText('2 blocked workstreams'));
    expect(screen.queryByText('Paused Stream')).not.toBeInTheDocument();

    // Workstream stage previews, progress bars, blocker/next-step, and filter tabs
    fireEvent.click(screen.getByRole('button', { name: 'active' }));
    expect(screen.getByText('Completed release build')).toBeInTheDocument();
    expect(screen.getByText('Next: Run live smoke test')).toBeInTheDocument();
    expect(screen.getByText('3/5 todos')).toBeInTheDocument();
    expect(screen.getByText('Blocker: Need S3 credentials')).toBeInTheDocument();
    expect(screen.getByText('Paused')).toBeInTheDocument();
    expect(screen.queryByText('Done Stream')).not.toBeInTheDocument();

    fireEvent.click(screen.getAllByRole('button', { name: 'done' })[0]);
    expect(screen.getByText('Done Stream')).toBeInTheDocument();
    expect(screen.getByText('Completed Stream')).toBeInTheDocument();
    expect(screen.getAllByText('completed-stream').length).toBeGreaterThanOrEqual(1);

    fireEvent.click(screen.getAllByRole('button', { name: 'all' })[0]);
    expect(screen.getByText('Alpha Stream')).toBeInTheDocument();

    // Search workstreams (matching & empty state)
    const wsSearch = screen.getByPlaceholderText(/Filter workstreams by title/);
    fireEvent.change(wsSearch, { target: { value: 'credentials' } });
    expect(screen.getAllByText('Blocked Stream').length).toBeGreaterThanOrEqual(2);
    expect(screen.queryByText('Alpha Stream')).not.toBeInTheDocument();
    fireEvent.change(wsSearch, { target: { value: 'no-such-ws-xyz' } });
    expect(screen.getByText('No workstreams match this filter.')).toBeInTheDocument();
    fireEvent.change(wsSearch, { target: { value: '' } });

    // Open Workstream title, Timeline button, and View all
    fireEvent.click(screen.getByRole('button', { name: 'Alpha Stream' }));
    expect(onOpenWorkstream).toHaveBeenCalledWith('alpha-stream', 'overview');
    onOpenWorkstream.mockClear();
    fireEvent.click(screen.getAllByRole('button', { name: /Timeline/i })[0]);
    expect(onOpenWorkstream).toHaveBeenCalledWith('alpha-stream', 'overview');
    fireEvent.click(screen.getByText('View all 6 →'));
    expect(onNavigateTab).toHaveBeenCalledWith('workstreams');

    // Todo linked workstream chip jump
    fireEvent.click(screen.getAllByRole('button', { name: 'alpha-stream' })[0]);
    expect(onOpenWorkstream).toHaveBeenCalledWith('alpha-stream', 'overview');

    // Quiet Autopilot Footer & 14-day cadence + active sessions
    expect(screen.getByText('other')).toBeInTheDocument();
    expect(screen.getByText('1200 memories')).toBeInTheDocument();
    expect(screen.getByText('1/2 Data Cards')).toBeInTheDocument();
    expect(screen.getByText('14 learnings · 9 evals')).toBeInTheDocument();
    expect(screen.getByText(/7 events · \d+\/14d/)).toBeInTheDocument();
    expect(screen.getByText('Active Agents (3)')).toBeInTheDocument();
    expect(screen.getByText(/\/repo\/subpkg · 2 edits/)).toBeInTheDocument();
    expect(screen.getByText(/\/fallback\/root · 1 edits/)).toBeInTheDocument();
    expect(screen.getByText(/no project · 0 edits/)).toBeInTheDocument();

    // Clicking a 14-day cadence tile without onOpenDailyDate falls back to onNavigateTab('daily')
    const cadenceTiles = screen.getAllByRole('button', { name: /^Inspect \d{4}-\d{2}-\d{2}/ });
    expect(cadenceTiles).toHaveLength(14);
    fireEvent.click(cadenceTiles[13]);
    expect(onNavigateTab).toHaveBeenCalledWith('daily');

    fireEvent.click(screen.getByTitle('analytics: 5 memories'));
    fireEvent.click(screen.getByText('analytics'));
    fireEvent.click(screen.getByText('1200 memories'));
    fireEvent.click(screen.getByText('1/2 Data Cards'));
    fireEvent.click(screen.getByText('14 learnings · 9 evals'));
    expect(onNavigateTab).toHaveBeenCalledWith('memory');
    expect(onNavigateTab).toHaveBeenCalledWith('assets');
    expect(onNavigateTab).toHaveBeenCalledWith('inbox');
  });

  it('renders All Clear state, singular blocker badges, empty collections, and null status gracefully', async () => {
    spies.listWorkstreamsSpy.mockResolvedValue({ workstreams: [] });
    spies.listTodosSpy.mockResolvedValue({ todos: [] });
    spies.activitySpy.mockResolvedValue({ items: [] });
    spies.graphOverviewSpy.mockResolvedValue({
      init_keys: [],
      domain_counts: {},
      nodes: [],
      edges: [],
    });
    spies.listAssetsSpy.mockResolvedValue({ assets: [] });

    const { rerender } = render(
      <NowDashboard
        status={null}
        refreshTick={0}
        onNavigateTab={vi.fn()}
        onOpenWorkstream={vi.fn()}
        onOpenMemory={vi.fn()}
      />
    );

    await waitFor(() => {
      expect(screen.getByText(/All clear — no blocked workstreams/)).toBeInTheDocument();
    });

    expect(screen.getByText('~/.chaosfold')).toBeInTheDocument();
    expect(screen.getByText('No memory domains indexed yet.')).toBeInTheDocument();
    expect(screen.getByText('0 memories')).toBeInTheDocument();
    expect(screen.getByText('0/0 Data Cards')).toBeInTheDocument();
    expect(screen.getByText('0 learnings · 0 evals')).toBeInTheDocument();
    expect(screen.getByText('Active Agents (0)')).toBeInTheDocument();
    expect(screen.getByText('Agent-First Workstreams')).toBeInTheDocument();
    expect(
      screen.getByText(/Claude Code, Codex, Cursor, Antigravity, and other connected agents/i)
    ).toBeInTheDocument();
    expect(screen.getByText('Agent-First Todo Inbox')).toBeInTheDocument();
    // status === null (unknown/pending) must NOT falsely prescribe chaosfold install
    expect(screen.queryByText('chaosfold install')).not.toBeInTheDocument();

    // Singular blocker counts + <=5 domains (no 'other') + non-null empty status
    spies.graphOverviewSpy.mockResolvedValue(makeGraph({ analytics: 2 }));
    spies.listWorkstreamsSpy.mockResolvedValue({
      workstreams: [
        makeWorkstream({
          id: 'ws-b',
          status: 'blocked',
          blockers_count: 1,
          blocker_preview: 'Need key',
        }),
      ],
    });
    spies.listTodosSpy.mockResolvedValue({
      todos: [makeTodo({ id: 'tb', status: 'blocked', priority: 2 })],
    });

    rerender(
      <NowDashboard
        status={makeStatus({ home: '', counts: {}, active_sessions: [] })}
        refreshTick={1}
        onNavigateTab={vi.fn()}
        onOpenWorkstream={vi.fn()}
        onOpenMemory={vi.fn()}
      />
    );

    await waitFor(() => {
      expect(screen.getByText('Needs Your Decision (2)')).toBeInTheDocument();
    });
    expect(screen.getByText('1 blocked todo')).toBeInTheDocument();
    expect(screen.getByText('1 blocked workstream')).toBeInTheDocument();
    expect(screen.queryByText('other')).not.toBeInTheDocument();
  });

  it('filters chronological activity timeline and wires memory/workstream links', async () => {
    const onOpenWorkstream = vi.fn();
    const onOpenMemory = vi.fn();

    render(
      <NowDashboard
        status={makeStatus()}
        refreshTick={0}
        onNavigateTab={vi.fn()}
        onOpenWorkstream={onOpenWorkstream}
        onOpenMemory={onOpenMemory}
      />
    );

    await waitFor(() => {
      expect(screen.getByText('Released API gateway')).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: 'Storage WAL Invariants' }));
    expect(onOpenMemory).toHaveBeenCalledWith('storage.wal.invariants');

    fireEvent.click(screen.getByRole('button', { name: 'paused-stream' }));
    expect(onOpenWorkstream).toHaveBeenCalledWith('paused-stream', 'overview');

    fireEvent.click(screen.getByRole('button', { name: 'timeline' }));
    expect(screen.queryByText('Always flush WAL before close')).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: 'learning' }));
    expect(screen.getByText('Always flush WAL before close')).toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: 'memory' }));
    expect(screen.getByText('Storage WAL Invariants')).toBeInTheDocument();

    fireEvent.click(screen.getAllByRole('button', { name: 'all' })[2]);
    expect(screen.getByText('Released API gateway')).toBeInTheDocument();
  });

  it('logs milestones via button click and Enter key with and without workstream selection', async () => {
    const parentKeyDownSpy = vi.fn();
    render(
      <div onKeyDown={parentKeyDownSpy}>
        <NowDashboard
          status={makeStatus()}
          refreshTick={0}
          onNavigateTab={vi.fn()}
          onOpenWorkstream={vi.fn()}
          onOpenMemory={vi.fn()}
        />
      </div>
    );

    await waitFor(() => {
      expect(screen.getByText('Alpha Stream')).toBeInTheDocument();
    });

    expect(
      screen.queryByPlaceholderText('Log a milestone or decision to the immutable Timeline…')
    ).not.toBeInTheDocument();
    const toggleBtn = screen.getByRole('button', { name: /Log note/i });
    fireEvent.click(toggleBtn);

    const milestoneInput = screen.getByPlaceholderText(
      'Log a milestone or decision to the immutable Timeline…'
    );
    const logButton = screen.getByRole('button', { name: /^Log$/i });

    expect(logButton).toBeDisabled();
    fireEvent.change(milestoneInput, { target: { value: '   ' } });
    expect(logButton).toBeDisabled();
    fireEvent.keyDown(milestoneInput, { key: 'Enter' });
    expect(spies.createTimelineSpy).not.toHaveBeenCalled();

    fireEvent.change(milestoneInput, { target: { value: '  Cut release candidate  ' } });
    expect(logButton).not.toBeDisabled();
    parentKeyDownSpy.mockClear();
    fireEvent.keyDown(milestoneInput, { key: 'Escape' });
    expect(spies.createTimelineSpy).not.toHaveBeenCalled();
    expect(parentKeyDownSpy).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(screen.getByRole('button', { name: /Log note/i }));
    expect(
      screen.queryByPlaceholderText('Log a milestone or decision to the immutable Timeline…')
    ).not.toBeInTheDocument();

    // Re-opening preserves draft and submits cleanly
    fireEvent.click(screen.getByRole('button', { name: /Log note/i }));
    const reopenedInput = screen.getByPlaceholderText(
      'Log a milestone or decision to the immutable Timeline…'
    );
    const reopenedSelect = screen.getByDisplayValue('No workstream');
    const reopenedLogBtn = screen.getByRole('button', { name: /^Log$/i });

    fireEvent.click(reopenedLogBtn);
    await waitFor(() => {
      expect(spies.createTimelineSpy).toHaveBeenCalledWith({
        kind: 'milestone',
        summary: 'Cut release candidate',
        no_workstream: true,
      });
    });

    fireEvent.change(reopenedSelect, { target: { value: 'ws-1' } });
    fireEvent.change(reopenedInput, { target: { value: 'Merged storage PR' } });
    fireEvent.keyDown(reopenedInput, { key: 'Enter' });
    await waitFor(() => {
      expect(spies.createTimelineSpy).toHaveBeenCalledWith({
        kind: 'milestone',
        summary: 'Merged storage PR',
        workstream_id: 'ws-1',
      });
    });
    expect(spies.listWorkstreamsSpy).toHaveBeenCalledTimes(3);
  });

  it('filters todos, supports inline priority triage, omits Now TodoComposer/Edit button, and cycles every status including fallback', async () => {
    render(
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

    expect(screen.getByText('5 open')).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: /Add Todo/i })).not.toBeInTheDocument();
    expect(screen.queryByLabelText('New todo priority')).not.toBeInTheDocument();
    expect(screen.queryByTitle('Edit todo')).not.toBeInTheDocument();

    // Todo filter tabs: done, all, blocked, open
    fireEvent.click(screen.getAllByRole('button', { name: 'done' })[1]);
    expect(screen.getByText('Done P2 task')).toHaveClass('line-through');

    // Search mismatch while totalTodosCount > 0 shows filter-mismatch state (not Agent-First onboarding)
    fireEvent.change(screen.getByLabelText('Filter todos'), { target: { value: 'no-such-todo-xyz' } });
    expect(screen.getByText('No Todos in this view')).toBeInTheDocument();
    expect(screen.queryByText('Agent-First Todo Inbox')).not.toBeInTheDocument();
    fireEvent.change(screen.getByLabelText('Filter todos'), { target: { value: '' } });

    fireEvent.click(screen.getAllByRole('button', { name: 'all' })[1]);
    expect(screen.getByText('Cancelled P3 task')).toBeInTheDocument();

    // Inline P0-P3 priority triage sends minimal CAS update
    const nextPrioSelect = screen.getByLabelText('Priority for Next P2 task') as HTMLSelectElement;
    expect(nextPrioSelect.value).toBe('2');
    fireEvent.change(nextPrioSelect, { target: { value: '1' } });
    await waitFor(() => {
      expect(spies.manageTodoSpy).toHaveBeenCalledWith({
        action: 'update',
        id: 't-next',
        priority: 1,
        expected_revision: 'r2',
      });
    });

    const cycleCases: Array<{ titleAttr: string; id: string; next: string; rev: string }> = [
      { titleAttr: 'Status: inbox (click to advance)', id: 't-inbox', next: 'next', rev: 'r1' },
      { titleAttr: 'Status: next (click to advance)', id: 't-next', next: 'in_progress', rev: 'r2' },
      { titleAttr: 'Status: in_progress (click to advance)', id: 't-prog', next: 'done', rev: 'r3' },
      { titleAttr: 'Status: blocked (click to advance)', id: 't-blocked', next: 'in_progress', rev: 'r4' },
      { titleAttr: 'Status: done (click to advance)', id: 't-done', next: 'inbox', rev: 'r5' },
      { titleAttr: 'Status: cancelled (click to advance)', id: 't-cancelled', next: 'next', rev: 'r6' },
    ];

    for (const c of cycleCases) {
      spies.manageTodoSpy.mockClear();
      fireEvent.click(screen.getAllByTitle(c.titleAttr)[0]);
      await waitFor(() => {
        expect(spies.manageTodoSpy).toHaveBeenCalledWith({
          action: 'update',
          id: c.id,
          status: c.next,
          ...(c.id === 't-blocked' ? { blocker_reason: '' } : {}),
          expected_revision: c.rev,
        });
      });
    }
  });

  it('surfaces failed data assertions in the Attention Strip and navigates to Data Panel', async () => {
    const onNav = vi.fn();
    vi.spyOn(api, 'listWorkstreams').mockResolvedValue({ workstreams: [] });
    vi.spyOn(api, 'listTodos').mockResolvedValue({ todos: [] });
    vi.spyOn(api, 'activity').mockResolvedValue({ items: [] });
    vi.spyOn(api, 'graphOverview').mockResolvedValue({
      nodes: [],
      edges: [],
      domain_counts: {},
      init_keys: [],
    });
    const makeFailedAsset = (id: string) => ({
      id,
      scope_id: 'personal',
      uri: `dataset://crystallized/${id}`,
      title: `Dataset ${id}`,
      description: '',
      kind: 'parquet_dataset',
      storage_mode: 'managed',
      source_url: '',
      mount_name: 'personal_storage',
      remote_prefix: '',
      local_blob_sha256: '',
      mime_type: 'application/vnd.apache.parquet',
      byte_size: 100,
      object_count: 1,
      etag: 'e1',
      schema: {},
      descriptor: {
        granularity: 'collection',
        catalog_status: 'described',
        virtual_path: 'Crystallized/Parquet',
        when_to_use: '',
        not_for: '',
        aliases: [],
        entities: [],
        access_recipe: '',
        coverage: '',
      },
      current_version: 'v1',
      tags: [],
      derived_from: [],
      provenance: {},
      verification_status: 'failed',
      revision: '1',
      created_at: '2026-01-18T00:00:00Z',
      updated_at: '2026-01-18T00:00:00Z',
    });

    vi.spyOn(api, 'listAssets')
      .mockResolvedValueOnce({ assets: [makeFailedAsset('f1')] })
      .mockResolvedValueOnce({ assets: [makeFailedAsset('f1'), makeFailedAsset('f2')] });

    const { rerender } = render(
      <NowDashboard
        status={null}
        refreshTick={0}
        onNavigateTab={onNav}
        onOpenWorkstream={vi.fn()}
        onOpenMemory={vi.fn()}
      />
    );

    await waitFor(() => {
      expect(screen.getByRole('button', { name: '1 assertion failure' })).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: '1 assertion failure' }));
    expect(onNav).toHaveBeenCalledWith('assets');

    rerender(
      <NowDashboard
        status={null}
        refreshTick={1}
        onNavigateTab={onNav}
        onOpenWorkstream={vi.fn()}
        onOpenMemory={vi.fn()}
      />
    );
    await waitFor(() => {
      expect(screen.getByRole('button', { name: '2 assertion failures' })).toBeInTheDocument();
    });
  });

  it('clears milestone input after successful POST even when subsequent refresh GET fails (P2-06)', async () => {
    render(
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
    });

    spies.activitySpy.mockRejectedValueOnce(new Error('Transient refresh timeout'));
    spies.listWorkstreamsSpy.mockRejectedValueOnce(new Error('Transient execution timeout'));

    fireEvent.click(screen.getByRole('button', { name: /Log note/i }));
    const milestoneInput = screen.getByPlaceholderText(
      'Log a milestone or decision to the immutable Timeline…'
    ) as HTMLInputElement;
    fireEvent.change(milestoneInput, { target: { value: 'Durable milestone commit' } });
    fireEvent.keyDown(milestoneInput, { key: 'Enter' });

    await waitFor(() => {
      expect(spies.createTimelineSpy).toHaveBeenCalledWith({
        kind: 'milestone',
        summary: 'Durable milestone commit',
        no_workstream: true,
      });
    });
    await waitFor(() => expect(milestoneInput.value).toBe(''));
    expect(screen.queryByRole('alert')).toBeNull();
  });

  it('surfaces inline Retry error instead of false empty state when first-milestone refresh fails on an empty activity feed', async () => {
    spies.activitySpy.mockReset();
    spies.activitySpy.mockResolvedValueOnce({ items: [] });
    spies.activitySpy.mockRejectedValueOnce(new Error('Refresh failed after first milestone'));

    render(
      <NowDashboard
        status={makeStatus()}
        refreshTick={0}
        onNavigateTab={vi.fn()}
        onOpenWorkstream={vi.fn()}
        onOpenMemory={vi.fn()}
      />
    );
    await waitFor(() => {
      expect(screen.getByText(/No milestones or activity yet/)).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: /Log note/i }));
    const milestoneInput = screen.getByPlaceholderText(
      'Log a milestone or decision to the immutable Timeline…'
    ) as HTMLInputElement;
    fireEvent.change(milestoneInput, { target: { value: 'First durable milestone' } });
    fireEvent.keyDown(milestoneInput, { key: 'Enter' });

    await waitFor(() => expect(milestoneInput.value).toBe(''));
    await waitFor(() => {
      expect(screen.getByRole('alert')).toHaveTextContent('Refresh failed after first milestone');
    });
    expect(screen.getByRole('button', { name: 'Retry' })).toBeInTheDocument();
  });

  it('handles malformed activity batch payload ({ items: null }) without crashing NowDashboard', async () => {
    spies.activitySpy.mockReset();
    spies.activitySpy.mockResolvedValueOnce({ items: null as unknown as [] });

    render(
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
    });
    await waitFor(() => {
      expect(screen.getByRole('alert')).toHaveTextContent('Malformed activity response');
    });
  });

  it('ignores Enter key during IME composition on Recent Milestones input', async () => {
    render(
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
    });

    fireEvent.click(screen.getByRole('button', { name: /Log note/i }));
    const milestoneInput = screen.getByPlaceholderText(
      'Log a milestone or decision to the immutable Timeline…'
    ) as HTMLInputElement;
    fireEvent.change(milestoneInput, { target: { value: 'Draft IME milestone' } });

    const composingEv = new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true });
    Object.defineProperty(composingEv, 'isComposing', { value: true });
    fireEvent(milestoneInput, composingEv);
    expect(spies.createTimelineSpy).not.toHaveBeenCalled();

    fireEvent.keyDown(milestoneInput, { key: 'Enter' });
    await waitFor(() => {
      expect(spies.createTimelineSpy).toHaveBeenCalledTimes(1);
    });
  });

  it('surfaces graphOverview and listAssets failures explicitly instead of fake empty states and recovers on Retry', async () => {
    spies.graphOverviewSpy.mockRejectedValueOnce(new Error('graph 500'));
    spies.listAssetsSpy.mockRejectedValueOnce(new Error('assets 500'));

    render(
      <NowDashboard
        status={makeStatus()}
        activeScope="project:alpha"
        refreshTick={0}
        onNavigateTab={vi.fn()}
        onOpenWorkstream={vi.fn()}
        onOpenMemory={vi.fn()}
      />
    );

    await waitFor(() => {
      expect(screen.getByText('Data Cards unavailable')).toBeInTheDocument();
      expect(screen.getByText('— memories')).toBeInTheDocument();
    });
    expect(screen.queryByText('No memory domains indexed yet.')).not.toBeInTheDocument();
    expect(screen.queryByText('0/0 Data Cards')).not.toBeInTheDocument();
    expect(screen.getByRole('alert')).toHaveTextContent(/graph 500.*assets 500/);

    // Clicking Retry recovers both feeds
    spies.graphOverviewSpy.mockResolvedValueOnce(makeGraph({ analytics: 3 }));
    spies.listAssetsSpy.mockResolvedValueOnce({ assets: [] });
    fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
    await waitFor(() => {
      expect(screen.getByText('0/0 Data Cards')).toBeInTheDocument();
      expect(screen.getByText('analytics')).toBeInTheDocument();
    });
  });

  it('prevents a slow initial graphOverview failure from overwriting a newer Retry success', async () => {
    let rejectInitialGraph!: (err: Error) => void;
    spies.graphOverviewSpy.mockImplementationOnce(
      () => new Promise((_, reject) => { rejectInitialGraph = reject; })
    );
    spies.listAssetsSpy.mockRejectedValueOnce(new Error('assets 500'));

    render(
      <NowDashboard
        status={makeStatus()}
        activeScope="project:alpha"
        refreshTick={0}
        onNavigateTab={vi.fn()}
        onOpenWorkstream={vi.fn()}
        onOpenMemory={vi.fn()}
      />
    );

    await waitFor(() => {
      expect(screen.getByText('Data Cards unavailable')).toBeInTheDocument();
    });

    spies.graphOverviewSpy.mockResolvedValueOnce(makeGraph({ recovered: 4 }));
    spies.listAssetsSpy.mockResolvedValueOnce({ assets: [] });
    fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
    await waitFor(() => {
      expect(screen.getByText('recovered')).toBeInTheDocument();
      expect(screen.getByText('0/0 Data Cards')).toBeInTheDocument();
    });

    // Late rejection from the superseded initial batch must be ignored.
    rejectInitialGraph(new Error('stale graph 500'));
    await new Promise((r) => setTimeout(r, 20));
    expect(screen.getByText('recovered')).toBeInTheDocument();
    expect(screen.queryByRole('alert')).not.toBeInTheDocument();
  });

  it('AttentionStrip shows loading before hydration, degraded status on feed failure, and All clear only when loaded & healthy', async () => {
    let resolveAssets!: (v: { assets: [] }) => void;
    spies.listWorkstreamsSpy.mockResolvedValueOnce({ workstreams: [] });
    spies.listTodosSpy.mockResolvedValueOnce({ todos: [] });
    spies.listAssetsSpy.mockImplementationOnce(
      () =>
        new Promise((res) => {
          resolveAssets = res;
        })
    );

    render(
      <NowDashboard
        status={makeStatus()}
        refreshTick={0}
        onNavigateTab={vi.fn()}
        onOpenWorkstream={vi.fn()}
        onOpenMemory={vi.fn()}
      />
    );

    // 1. Before all three feeds resolve -> neutral loading status, NEVER green All clear!
    expect(
      screen.getByText(/Checking workstreams, todos, and data asset health/)
    ).toBeInTheDocument();
    expect(screen.queryByText(/All clear —/)).not.toBeInTheDocument();

    // 2. Once all three feeds succeed with zero issues -> green All clear!
    resolveAssets({ assets: [] });
    await waitFor(() => {
      expect(screen.getByText(/All clear —/)).toBeInTheDocument();
    });
  });

  it('AttentionStrip degrades to role=status on feed error without blocking actionable items or duplicating role=alert', async () => {
    spies.listWorkstreamsSpy.mockResolvedValueOnce({ workstreams: [] });
    spies.listTodosSpy.mockResolvedValueOnce({ todos: [] });
    spies.listAssetsSpy.mockRejectedValueOnce(new Error('assets backend offline'));

    render(
      <NowDashboard
        status={makeStatus()}
        refreshTick={0}
        onNavigateTab={vi.fn()}
        onOpenWorkstream={vi.fn()}
        onOpenMemory={vi.fn()}
      />
    );

    await waitFor(() => {
      expect(
        screen.getByText(/Unable to verify all execution health signals/)
      ).toBeInTheDocument();
    });
    expect(screen.queryByText(/All clear —/)).not.toBeInTheDocument();
    // Singular role="alert" preserved for NowAlertStack; degraded AttentionStrip uses role="status".
    expect(screen.getAllByRole('alert')).toHaveLength(1);
    expect(screen.getByRole('status')).toHaveTextContent(
      /Unable to verify all execution health signals/
    );
  });

  it('AttentionStrip preserves Needs Your Decision items when a feed fails alongside a blocked todo', async () => {
    spies.listWorkstreamsSpy.mockResolvedValueOnce({ workstreams: [] });
    spies.listAssetsSpy.mockRejectedValueOnce(new Error('assets backend offline'));

    render(
      <NowDashboard
        status={makeStatus()}
        refreshTick={0}
        onNavigateTab={vi.fn()}
        onOpenWorkstream={vi.fn()}
        onOpenMemory={vi.fn()}
      />
    );

    await waitFor(() => {
      expect(screen.getByText(/Needs Your Decision \(\d+\)/)).toBeInTheDocument();
      expect(screen.getByRole('alert')).toHaveTextContent(/assets backend offline/i);
    });
    const attentionSection = screen.getByText(/Needs Your Decision \(\d+\)/).closest('section')!;
    expect(within(attentionSection).getByText('Blocked P1 task')).toBeInTheDocument();
    expect(
      within(attentionSection).getAllByRole('button', { name: 'Unblock' }).length
    ).toBeGreaterThanOrEqual(1);
    expect(screen.queryByText(/Unable to verify all execution health signals/)).not.toBeInTheDocument();
    expect(screen.queryByText(/All clear —/)).not.toBeInTheDocument();
  });

  it('drops fixed 760px height when both Now boards are empty, hides timeline composer by default, and uses open-ended chaosfold install hint', async () => {
    vi.spyOn(api, 'listWorkstreams').mockResolvedValue({ workstreams: [] });
    vi.spyOn(api, 'listTodos').mockResolvedValue({ todos: [] });
    vi.spyOn(api, 'activity').mockResolvedValue({ items: [] });
    vi.spyOn(api, 'graphOverview').mockResolvedValue({
      nodes: [],
      edges: [],
      domain_counts: {},
      init_keys: [],
    });
    vi.spyOn(api, 'listAssets').mockResolvedValue({ assets: [] });

    const { container } = render(
      <NowDashboard
        status={{ ...makeStatus(), active_sessions: [] }}
        refreshTick={0}
        onNavigateTab={vi.fn()}
        onOpenWorkstream={vi.fn()}
        onOpenMemory={vi.fn()}
      />
    );

    await waitFor(() => {
      expect(screen.getByText('Agent-First Workstreams')).toBeInTheDocument();
      expect(screen.getByText('Agent-First Todo Inbox')).toBeInTheDocument();
    });
    expect(container.querySelector('.lg\\:h-\\[760px\\]')).toBeNull();
    expect(screen.queryByPlaceholderText(/Log a milestone/i)).not.toBeInTheDocument();
    expect(screen.getByRole('button', { name: /Log note/i })).toHaveAttribute('aria-expanded', 'false');
    expect(
      screen.getByText(/No milestones or activity yet — updates from connected agents appear here automatically/i)
    ).toBeInTheDocument();
    expect(screen.queryByText(/--claude --codex/i)).not.toBeInTheDocument();
    expect(screen.getAllByText('chaosfold install').length).toBeGreaterThanOrEqual(2);
  });

  it('distinguishes activity loading and failure from empty state, guards concurrent Retry, and normalizes blank milestone errors', async () => {
    let rejectFirstActivity!: (err: Error) => void;
    let resolveRetryActivity!: (v: { items: [] }) => void;
    spies.activitySpy
      .mockImplementationOnce(
        () =>
          new Promise((_, rej) => {
            rejectFirstActivity = rej;
          })
      )
      .mockImplementationOnce(
        () =>
          new Promise((res) => {
            resolveRetryActivity = res;
          })
      );
    spies.createTimelineSpy.mockRejectedValueOnce(new Error('   '));

    render(
      <NowDashboard
        status={makeStatus()}
        refreshTick={0}
        onNavigateTab={vi.fn()}
        onOpenWorkstream={vi.fn()}
        onOpenMemory={vi.fn()}
      />
    );

    // Pending initial load MUST show Loading activity…, NOT fake empty copy
    expect(screen.getByText('Loading activity…')).toBeInTheDocument();
    expect(screen.queryByText(/No milestones or activity yet/i)).not.toBeInTheDocument();

    // Failure MUST surface accessible error + Retry instead of fake empty copy
    rejectFirstActivity(new Error('activity 503'));
    await waitFor(() => {
      expect(screen.getByRole('alert')).toHaveTextContent('activity 503');
    });
    expect(screen.queryByText(/No milestones or activity yet/i)).not.toBeInTheDocument();

    // Double-clicking Retry while in flight MUST issue only one request and show disabled Retrying…
    const retryBtn = screen.getByRole('button', { name: 'Retry' });
    fireEvent.click(retryBtn);
    fireEvent.click(retryBtn);
    expect(spies.activitySpy).toHaveBeenCalledTimes(2);
    expect(screen.getByRole('button', { name: 'Retrying…' })).toBeDisabled();

    resolveRetryActivity({ items: [] });
    await waitFor(() => {
      expect(
        screen.getByText(/No milestones or activity yet — updates from connected agents appear here automatically/i)
      ).toBeInTheDocument();
    });

    // Blank Error message on milestone POST falls back to readable error text
    fireEvent.click(screen.getByRole('button', { name: /Log note/i }));
    fireEvent.change(
      screen.getByPlaceholderText('Log a milestone or decision to the immutable Timeline…'),
      { target: { value: 'Trigger blank error' } }
    );
    fireEvent.click(screen.getByRole('button', { name: /^Log$/i }));
    await waitFor(() => {
      expect(screen.getByRole('alert')).toHaveTextContent('Failed to log milestone');
    });
  });

  it('surfaces activity error if post-milestone reload fails before initial activity ever loaded and avoids duplicate alerts under active filter', async () => {
    spies.activitySpy
      .mockImplementationOnce(() => new Promise(() => {}))
      .mockRejectedValueOnce(new Error('reload 503'))
      .mockResolvedValueOnce({
        items: [
          {
            id: 't1',
            source_type: 'timeline',
            kind: 'milestone',
            title: 'Shipped milestone',
            summary: '',
            status: 'logged',
            timestamp: '2025-11-27T10:00:00Z',
            workstream_slug: '',
            entity_ref: 't1',
          },
        ],
      })
      .mockRejectedValueOnce(new Error('filtered refresh 502'));

    const parentKeyDownSpy = vi.fn();
    const { rerender } = render(
      <div onKeyDown={parentKeyDownSpy}>
        <NowDashboard
          status={makeStatus()}
          refreshTick={0}
          onNavigateTab={vi.fn()}
          onOpenWorkstream={vi.fn()}
          onOpenMemory={vi.fn()}
        />
      </div>
    );

    expect(screen.getByText('Loading activity…')).toBeInTheDocument();

    // Open composer, verify composing Escape stops propagation without closing
    fireEvent.click(screen.getByRole('button', { name: /Log note/i }));
    const input = screen.getByPlaceholderText(
      'Log a milestone or decision to the immutable Timeline…'
    );
    const composingEsc = new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true });
    Object.defineProperty(composingEsc, 'isComposing', { value: true });
    fireEvent(input, composingEsc);
    expect(parentKeyDownSpy).not.toHaveBeenCalled();
    expect(input).toBeInTheDocument();

    // Submit milestone while initial activity is still pending; post-POST reload rejects -> MUST show alert + Retry instead of stranding Loading activity…
    fireEvent.change(input, { target: { value: 'First milestone' } });
    fireEvent.click(screen.getByRole('button', { name: /^Log$/i }));
    await waitFor(() => {
      expect(screen.getByRole('alert')).toHaveTextContent('reload 503');
    });

    // Retry loads 1 timeline item, then filter to 'learning' (0 matches) and fail refreshTick -> MUST show only 1 alert, not duplicate alerts
    fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
    await waitFor(() => {
      expect(screen.getByText('Shipped milestone')).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: 'learning' }));
    expect(screen.getByText('No activity matches this filter.')).toBeInTheDocument();

    rerender(
      <div onKeyDown={parentKeyDownSpy}>
        <NowDashboard
          status={makeStatus()}
          refreshTick={1}
          onNavigateTab={vi.fn()}
          onOpenWorkstream={vi.fn()}
          onOpenMemory={vi.fn()}
        />
      </div>
    );
    await waitFor(() => {
      expect(screen.getAllByRole('alert')).toHaveLength(1);
      expect(screen.getByRole('alert')).toHaveTextContent('filtered refresh 502');
    });
  });
});
