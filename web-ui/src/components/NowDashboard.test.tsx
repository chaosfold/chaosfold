import { describe, it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/react';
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

    // Unblock button inside attention strip
    fireEvent.click(screen.getAllByRole('button', { name: 'Unblock' })[0]);
    await waitFor(() =>
      expect(spies.manageTodoSpy).toHaveBeenCalledWith({
        action: 'update',
        id: 't-blocked',
        status: 'in_progress',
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
    expect(screen.getByText('No Todos in this view')).toBeInTheDocument();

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

    const milestoneInput = screen.getByPlaceholderText(
      'Log a milestone or decision to the immutable Timeline…'
    );
    const wsSelect = screen.getByDisplayValue('No workstream');
    const logButton = screen.getByRole('button', { name: /Log/i });

    fireEvent.click(logButton);
    fireEvent.change(milestoneInput, { target: { value: '   ' } });
    fireEvent.keyDown(milestoneInput, { key: 'Enter' });
    expect(spies.createTimelineSpy).not.toHaveBeenCalled();

    fireEvent.change(milestoneInput, { target: { value: '  Cut release candidate  ' } });
    fireEvent.keyDown(milestoneInput, { key: 'Escape' });
    expect(spies.createTimelineSpy).not.toHaveBeenCalled();

    fireEvent.click(logButton);
    await waitFor(() => {
      expect(spies.createTimelineSpy).toHaveBeenCalledWith({
        kind: 'milestone',
        summary: 'Cut release candidate',
        workstream_id: undefined,
      });
    });

    fireEvent.change(wsSelect, { target: { value: 'ws-1' } });
    fireEvent.change(milestoneInput, { target: { value: 'Merged storage PR' } });
    fireEvent.keyDown(milestoneInput, { key: 'Enter' });
    await waitFor(() => {
      expect(spies.createTimelineSpy).toHaveBeenCalledWith({
        kind: 'milestone',
        summary: 'Merged storage PR',
        workstream_id: 'ws-1',
      });
    });
    expect(spies.listWorkstreamsSpy).toHaveBeenCalledTimes(3);
  });

  it('filters todos, creates todos, renders all priority/status variants, and cycles every status including fallback', async () => {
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

    // Todo filter tabs: done, all, blocked, open
    fireEvent.click(screen.getAllByRole('button', { name: 'done' })[1]);
    expect(screen.getByText('Done P2 task')).toHaveClass('line-through');

    fireEvent.click(screen.getAllByRole('button', { name: 'all' })[1]);
    expect(screen.getByText('Cancelled P3 task')).toBeInTheDocument();

    const todoInput = screen.getByPlaceholderText('Add an actionable next step or blocker…');
    const prioSelect = screen.getByLabelText('New todo priority');
    const todoWsSelect = screen.getByLabelText('New todo workstream');
    const addButton = screen.getByRole('button', { name: /Add Todo/i });
    const statusTabs = screen.getByRole('tablist', { name: 'Filter todos by status' });

    expect(screen.getByText('New Todo')).toBeInTheDocument();
    expect(prioSelect).toHaveDisplayValue('Priority: P2 Normal');
    expect(todoWsSelect).toHaveDisplayValue('No workstream (optional)');
    expect(screen.queryByText('Any workstream')).not.toBeInTheDocument();
    expect(
      todoInput.compareDocumentPosition(statusTabs) & Node.DOCUMENT_POSITION_FOLLOWING
    ).toBeTruthy();

    fireEvent.click(addButton);
    fireEvent.change(todoInput, { target: { value: '   ' } });
    fireEvent.keyDown(todoInput, { key: 'Enter' });
    expect(spies.manageTodoSpy).not.toHaveBeenCalled();

    fireEvent.change(todoInput, { target: { value: '  Write unit tests  ' } });
    fireEvent.keyDown(todoInput, { key: 'Tab' });
    expect(spies.manageTodoSpy).not.toHaveBeenCalled();

    fireEvent.click(addButton);
    await waitFor(() => {
      expect(spies.manageTodoSpy).toHaveBeenCalledWith({
        action: 'create',
        title: 'Write unit tests',
        priority: 2,
        clear_workstream: true,
        source: 'user',
        status: 'next',
      });
    });

    fireEvent.change(prioSelect, { target: { value: '1' } });
    fireEvent.change(todoWsSelect, { target: { value: 'ws-1' } });
    fireEvent.change(todoInput, { target: { value: 'Unblock CI pipeline' } });
    spies.manageTodoSpy.mockClear();
    fireEvent.keyDown(todoInput, { key: 'Enter' });
    expect(spies.manageTodoSpy).not.toHaveBeenCalled();

    fireEvent.click(addButton);
    await waitFor(() => {
      expect(spies.manageTodoSpy).toHaveBeenCalledWith({
        action: 'create',
        title: 'Unblock CI pipeline',
        priority: 1,
        workstream_id: 'ws-1',
        source: 'user',
        status: 'next',
      });
    });

    // Attach + deduplicate + remove + paste image in New Todo composer (including image-only fallback title)
    const att1 = {
      blob_file: 'a'.repeat(64) + '.png',
      filename: 'ui-bug.png',
      mime_type: 'image/png',
      byte_size: 512,
    };
    const att2 = {
      blob_file: 'b'.repeat(64) + '.png',
      filename: 'pasted.png',
      mime_type: 'image/png',
      byte_size: 256,
    };
    vi.spyOn(api, 'uploadTodoImage')
      .mockResolvedValueOnce({ attachment: att1 })
      .mockResolvedValueOnce({ attachment: att1 })
      .mockResolvedValueOnce({ attachment: att2 });

    const imgInput = screen.getByLabelText('Upload todo image');
    const f1 = new File([new Uint8Array([1, 2])], 'ui-bug.png', { type: 'image/png' });
    fireEvent.change(imgInput, { target: { files: [f1] } });
    await waitFor(() => {
      expect(screen.getByText('ui-bug.png')).toBeInTheDocument();
    });
    fireEvent.change(imgInput, { target: { files: [f1] } });
    await waitFor(() => {
      expect(screen.getAllByText('ui-bug.png').length).toBe(1);
    });
    const f2 = new File([new Uint8Array([3, 4])], 'pasted.png', { type: 'image/png' });
    fireEvent.paste(todoInput, {
      clipboardData: { items: [{ type: 'image/png', getAsFile: () => f2 }] },
    });
    await waitFor(() => {
      expect(screen.getByText('pasted.png')).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: 'Remove ui-bug.png' }));
    expect(screen.queryByText('ui-bug.png')).not.toBeInTheDocument();

    spies.manageTodoSpy.mockClear();
    fireEvent.click(addButton);
    await waitFor(() => {
      expect(spies.manageTodoSpy).toHaveBeenCalledWith({
        action: 'create',
        title: 'pasted.png',
        priority: 1,
        workstream_id: 'ws-1',
        source: 'user',
        status: 'next',
        attachments: [att2],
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

    const milestoneInput = screen.getByPlaceholderText(
      'Log a milestone or decision to the immutable Timeline…'
    ) as HTMLInputElement;
    fireEvent.change(milestoneInput, { target: { value: 'Durable milestone commit' } });
    fireEvent.keyDown(milestoneInput, { key: 'Enter' });

    await waitFor(() => {
      expect(spies.createTimelineSpy).toHaveBeenCalledWith({
        kind: 'milestone',
        summary: 'Durable milestone commit',
        workstream_id: undefined,
      });
    });
    await waitFor(() => expect(milestoneInput.value).toBe(''));
    expect(screen.queryByRole('alert')).toBeNull();
  });
});
