import { describe, it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/react';
import { NowDashboard } from '../NowDashboard';
import { api, ApiError } from '../../lib/api';
import {
  makeSession,
  makeStatus,
  makeTodo,
  makeWorkstream,
  setupNowDashboardSpies,
  type NowDashboardSpies,
} from '../../test/nowDaily/nowFixtures';

describe('NowDashboard (Workstream Lifecycle, DAG Handlers, Cadence & Active Agents)', () => {
  let spies: NowDashboardSpies;

  beforeEach(() => {
    vi.restoreAllMocks();
    spies = setupNowDashboardSpies();
  });

  it('supports manual Mark Done (1-click when 0 open todos vs open-todo archive prompt surviving SSE) and Reopen while excluding done workstreams from selectors', async () => {
    const manageWsSpy = vi.spyOn(api, 'manageWorkstream').mockResolvedValue({
      workstream: {
        id: 'ws-1',
        scope_id: 'personal',
        slug: 'alpha-stream',
        title: 'Alpha Stream',
        status: 'done',
        goal: '',
        current_state: '',
        decisions: [],
        blockers: [],
        open_questions: [],
        next_steps: [],
        touched_files: [],
        repo_refs: [],
        canvas_layout: {},
        revision: 'rev-2',
        created_at: '2026-01-01T00:00:00Z',
        updated_at: '2026-01-16T00:00:00Z',
      },
      cancelled_todos_count: 2,
    });
    const wsWithAllDone = makeWorkstream({
      id: 'ws-9of9',
      slug: 'event-collector-sync',
      title: 'Telemetry Event Collectors',
      status: 'active',
      open_todos_count: 0,
      done_todos_count: 9,
    });
    spies.listWorkstreamsSpy.mockResolvedValue({
      workstreams: [wsWithAllDone, ...spies.sampleWorkstreams],
    });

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
      expect(screen.getByText('Telemetry Event Collectors')).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: /Log note/i }));
    const milestoneWsOptions = Array.from(
      (screen.getByLabelText('Milestone workstream') as HTMLSelectElement).options
    ).map((o) => o.text);
    expect(milestoneWsOptions).toContain('alpha-stream');
    expect(milestoneWsOptions).not.toContain('done-stream');
    expect(milestoneWsOptions).not.toContain('completed-stream');

    // 1. Workstream with 0 open todos marks done immediately in 1 click without prompt
    const markDoneBtns = screen.getAllByRole('button', { name: 'Mark Done' });
    fireEvent.click(markDoneBtns[0]);
    await waitFor(() => {
      expect(manageWsSpy).toHaveBeenCalledWith({
        action: 'update',
        slug: 'event-collector-sync',
        status: 'done',
      });
    });

    // 2. Workstream with open todos (>0) opens inline prompt, which SURVIVES live SSE `refreshTick`
    manageWsSpy.mockClear();
    fireEvent.click(screen.getAllByRole('button', { name: 'Mark Done' })[1]);
    expect(
      screen.getByText('2 open todo(s) unfinished — complete, cancel, or keep them?')
    ).toBeInTheDocument();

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
      expect(spies.listWorkstreamsSpy).toHaveBeenCalledTimes(3);
    });
    expect(
      screen.getByText('2 open todo(s) unfinished — complete, cancel, or keep them?')
    ).toBeInTheDocument();

    // Dismiss via Keep Active
    fireEvent.click(screen.getByRole('button', { name: 'Keep Active' }));
    expect(
      screen.queryByText('2 open todo(s) unfinished — complete, cancel, or keep them?')
    ).not.toBeInTheDocument();
    expect(manageWsSpy).not.toHaveBeenCalled();

    // Re-open prompt -> Done Only
    fireEvent.click(screen.getAllByRole('button', { name: 'Mark Done' })[1]);
    fireEvent.click(screen.getByRole('button', { name: 'Done Only' }));
    await waitFor(() => {
      expect(manageWsSpy).toHaveBeenCalledWith({
        action: 'update',
        slug: 'alpha-stream',
        status: 'done',
      });
    });

    // Re-open prompt -> Done + Complete Todos
    manageWsSpy.mockClear();
    fireEvent.click(screen.getAllByRole('button', { name: 'Mark Done' })[1]);
    fireEvent.click(screen.getByRole('button', { name: 'Done + Complete Todos' }));
    await waitFor(() => {
      expect(manageWsSpy).toHaveBeenCalledWith({
        action: 'update',
        slug: 'alpha-stream',
        status: 'done',
        complete_open_todos: true,
      });
    });

    // Re-open prompt -> Done + Cancel Todos
    manageWsSpy.mockClear();
    fireEvent.click(screen.getAllByRole('button', { name: 'Mark Done' })[1]);
    fireEvent.click(screen.getByRole('button', { name: 'Done + Cancel Todos' }));
    await waitFor(() => {
      expect(manageWsSpy).toHaveBeenCalledWith({
        action: 'update',
        slug: 'alpha-stream',
        status: 'done',
        cancel_open_todos: true,
      });
    });

    // Switch to Done filter -> Reopen a completed workstream
    manageWsSpy.mockClear();
    fireEvent.click(screen.getAllByRole('button', { name: 'done' })[0]);
    fireEvent.click(screen.getAllByRole('button', { name: 'Reopen' })[0]);
    await waitFor(() => {
      expect(manageWsSpy).toHaveBeenCalledWith({
        action: 'update',
        slug: 'done-stream',
        status: 'active',
      });
    });
  });

  it('tucks child workstreams under their master, keeps legacy top-level planned visible with Start action, and shows clickable sub-streams badge', async () => {
    const onOpenWorkstream = vi.fn();
    const manageWsSpy = vi.spyOn(api, 'manageWorkstream').mockResolvedValue({
      workstream: {
        id: 'ws_legacy_planned',
        scope_id: 'personal',
        slug: 'legacy-top-planned',
        title: 'Legacy Top Planned',
        status: 'active',
        goal: '',
        current_state: '',
        cautions: [],
        decisions: [],
        blockers: [],
        open_questions: [],
        next_steps: [],
        touched_files: [],
        repo_refs: [],
        canvas_layout: {},
        revision: 'rev1',
        created_at: '2026-02-02T00:00:00Z',
        updated_at: '2026-02-02T00:00:00Z',
      },
    });
    vi.spyOn(api, 'listWorkstreams').mockResolvedValue({
      workstreams: [
        makeWorkstream({
          id: 'ws_master',
          slug: 'campaign-master',
          title: 'Campaign Master',
          status: 'active',
          child_workstreams_count: 2,
        }),
        makeWorkstream({
          id: 'ws_child_1',
          slug: 'campaign-w1',
          title: 'Hidden Child W1',
          status: 'active',
          parent_workstream_id: 'ws_master',
        }),
        makeWorkstream({
          id: 'ws_child_2',
          slug: 'campaign-w2',
          title: 'Hidden Planned W2',
          status: 'planned',
          parent_workstream_id: 'ws_master',
        }),
        makeWorkstream({
          id: 'ws_legacy_planned',
          slug: 'legacy-top-planned',
          title: 'Legacy Top Planned',
          status: 'planned',
        }),
      ],
    });
    vi.spyOn(api, 'listTodos').mockResolvedValue({ todos: [] });
    vi.spyOn(api, 'activity').mockResolvedValue({ items: [] });
    vi.spyOn(api, 'listAssets').mockResolvedValue({ assets: [] });

    render(
      <NowDashboard
        status={makeStatus()}
        refreshTick={0}
        onNavigateTab={vi.fn()}
        onOpenWorkstream={onOpenWorkstream}
        onOpenMemory={vi.fn()}
      />
    );

    await waitFor(() => {
      expect(screen.getByText('Campaign Master')).toBeInTheDocument();
    });
    expect(screen.queryByText('Hidden Child W1')).not.toBeInTheDocument();
    expect(screen.queryByText('Hidden Planned W2')).not.toBeInTheDocument();
    expect(screen.getByText('Legacy Top Planned')).toBeInTheDocument();
    expect(screen.getByText('Planned')).toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: 'Start' }));
    await waitFor(() => {
      expect(manageWsSpy).toHaveBeenCalledWith({
        action: 'update',
        slug: 'legacy-top-planned',
        status: 'active',
      });
    });

    fireEvent.click(screen.getByRole('button', { name: '2 sub-streams' }));
    expect(onOpenWorkstream).toHaveBeenCalledWith('campaign-master', 'overview');

    fireEvent.change(
      screen.getByPlaceholderText('Filter workstreams by title, slug, or next step…'),
      { target: { value: 'Hidden Planned W2' } }
    );
    expect(screen.getByText('Hidden Planned W2')).toBeInTheDocument();
  });

  it('displays handling workstream pills, No sub-stream for unclaimed Master todos, and No workstream for standalone todos', async () => {
    const onOpenWorkstream = vi.fn();
    vi.spyOn(api, 'listWorkstreams').mockResolvedValue({
      workstreams: [
        makeWorkstream({
          id: 'ws_master',
          slug: 'campaign-master',
          title: 'Campaign Master',
          status: 'active',
          child_workstreams_count: 1,
        }),
        makeWorkstream({
          id: 'ws_child',
          slug: 'campaign-w1',
          title: 'Campaign Worker 1',
          status: 'active',
          parent_workstream_id: 'ws_master',
          parent_todo_id: 'tod_master_claimed',
        }),
      ],
    });
    vi.spyOn(api, 'listTodos').mockResolvedValue({
      todos: [
        makeTodo({
          id: 'tod_master_claimed',
          workstream_id: 'ws_master',
          title: 'Master Claimed Task',
          description: '## Delegated Spec\nBeing executed in campaign-w1.',
          status: 'next',
        }),
        makeTodo({
          id: 'tod_master_unclaimed',
          workstream_id: 'ws_master',
          title: 'Master Unassigned Task',
          status: 'next',
        }),
        makeTodo({
          id: 'tod_standalone',
          workstream_id: null,
          title: 'Standalone Unlinked Task',
          status: 'inbox',
        }),
      ],
    });
    vi.spyOn(api, 'activity').mockResolvedValue({ items: [] });
    vi.spyOn(api, 'listAssets').mockResolvedValue({ assets: [] });

    render(
      <NowDashboard
        status={makeStatus()}
        refreshTick={0}
        onNavigateTab={vi.fn()}
        onOpenWorkstream={onOpenWorkstream}
        onOpenMemory={vi.fn()}
      />
    );

    await waitFor(() => {
      expect(screen.getByText('Master Claimed Task')).toBeInTheDocument();
    });
    expect(screen.getByText('No sub-stream')).toBeInTheDocument();
    expect(screen.getByTitle('Not linked to any workstream')).toHaveTextContent('No workstream');

    fireEvent.click(screen.getByRole('button', { name: 'Open handling workstream campaign-w1' }));
    expect(onOpenWorkstream).toHaveBeenCalledWith('campaign-w1', 'overview');

    onOpenWorkstream.mockClear();
    fireEvent.click(screen.getByRole('button', { name: 'Master Claimed Task' }));
    fireEvent.click(
      screen.getByRole('button', { name: 'View markdown document for Master Claimed Task' })
    );
    const dialog = screen.getByRole('dialog', { name: 'Todo document: Master Claimed Task' });
    const modalHandlerBtn = Array.from(dialog.querySelectorAll('button')).find((b) =>
      b.getAttribute('aria-label')?.includes('Open handling workstream campaign-w1')
    )!;
    fireEvent.click(modalHandlerBtn);
    expect(onOpenWorkstream).toHaveBeenCalledWith('campaign-w1', 'overview');
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
  });

  it('uses real 14-day daily rollup counts (>80 events), opens exact Daily date, and auto-collapses Active Agents across SSE', async () => {
    const localYmd = (daysAgo: number) => {
      const d = new Date(Date.now() - daysAgo * 86_400_000);
      return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`;
    };
    const d0 = localYmd(0);
    const d1 = localYmd(1);
    const d5 = localYmd(5);
    const d12 = localYmd(12);
    spies.listDailySpy.mockResolvedValue({
      from_date: localYmd(13),
      to_date: d0,
      tz_offset_minutes: 120,
      days: [
        {
          date: d0,
          weekday: 'Fri',
          headline: '',
          has_note: false,
          total_events: 100,
          imported_events: 0,
          session_count: 10,
          counts: { timeline: 60, session: 40, memory: 0 },
          workstreams: [],
        },
        {
          date: d1,
          weekday: 'Thu',
          headline: '',
          has_note: false,
          total_events: 50,
          imported_events: 0,
          session_count: 5,
          counts: { timeline: 50 },
          workstreams: [],
        },
        {
          date: d5,
          weekday: 'Sun',
          headline: '',
          has_note: false,
          total_events: 15,
          imported_events: 0,
          session_count: 2,
          counts: { session: 15 },
          workstreams: [],
        },
        {
          date: d12,
          weekday: 'Sun',
          headline: '',
          has_note: false,
          total_events: 5,
          imported_events: 0,
          session_count: 1,
          counts: {},
          workstreams: [],
        },
      ],
    });

    const nineSessions = [
      ...Array.from({ length: 8 }, (_, idx) =>
        makeSession({
          session_id: `sess-idle-${idx}`,
          client_name: idx % 2 === 0 ? 'codex' : 'cursor',
          cwd: `/workspace/idle-proj-${idx}`,
          touched_files: [],
          last_seen_at: `2026-01-30T0${idx}:00:00Z`,
        })
      ),
      makeSession({
        session_id: 'sess-hot-edits',
        client_name: 'cursor',
        cwd: '/workspace/hot-editing-proj',
        touched_files: Array.from({ length: 11 }, (_, k) => `file_${k}.rs`),
        last_seen_at: '2026-01-30T01:00:00Z',
      }),
    ];

    const onOpenDailyDate = vi.fn();
    const { rerender } = render(
      <NowDashboard
        status={makeStatus({ active_sessions: nineSessions })}
        refreshTick={0}
        onNavigateTab={vi.fn()}
        onOpenDailyDate={onOpenDailyDate}
        onOpenWorkstream={vi.fn()}
        onOpenMemory={vi.fn()}
      />
    );

    await waitFor(() => {
      expect(screen.getByText('170 events · 4/14d')).toBeInTheDocument();
    });

    const peakTile = screen.getByRole('button', { name: `Inspect ${d0} (100 events)` });
    expect(peakTile).toHaveAttribute('title', `${d0}: 100 events (60 timeline · 40 session)`);
    const quietTile = screen.getByRole('button', { name: `Inspect ${localYmd(2)} (0 events)` });
    expect(quietTile).toHaveAttribute('title', `${localYmd(2)}: 0 events`);
    fireEvent.click(peakTile);
    expect(onOpenDailyDate).toHaveBeenCalledWith(d0);

    expect(screen.getByText('Active Agents (9)')).toBeInTheDocument();
    expect(screen.getByText(/\/workspace\/hot-editing-proj · 11 edits/)).toBeInTheDocument();
    expect(screen.queryByText(/\/workspace\/idle-proj-0 · 0 edits/)).not.toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Show all active agents' })).toHaveAttribute(
      'aria-expanded',
      'false'
    );
    fireEvent.click(screen.getByRole('button', { name: '+3 more' }));
    expect(screen.getByText(/\/workspace\/idle-proj-0 · 0 edits/)).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Collapse active agents' })).toHaveAttribute(
      'aria-expanded',
      'true'
    );

    rerender(
      <NowDashboard
        status={makeStatus({ active_sessions: nineSessions })}
        refreshTick={1}
        onNavigateTab={vi.fn()}
        onOpenDailyDate={onOpenDailyDate}
        onOpenWorkstream={vi.fn()}
        onOpenMemory={vi.fn()}
      />
    );
    await waitFor(() => {
      expect(spies.listDailySpy.mock.calls.length).toBeGreaterThanOrEqual(2);
    });
    expect(screen.getByText(/\/workspace\/idle-proj-0 · 0 edits/)).toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: 'Collapse active agents' }));
    expect(screen.queryByText(/\/workspace\/idle-proj-0 · 0 edits/)).not.toBeInTheDocument();
    expect(screen.getByRole('button', { name: '+3 more' })).toBeInTheDocument();
  });

  it('sorts pinned workstreams first on Now dashboard, toggles Pin/Unpin, and disables Mark Done while pinned', async () => {
    let standingPinned = true;
    vi.spyOn(api, 'listWorkstreams').mockImplementation(async () => ({
      workstreams: [
        makeWorkstream({
          id: 'ws_newer',
          slug: 'newer-task',
          title: 'Newer Unpinned Task',
          status: 'active',
          pinned: false,
          updated_at: '2026-02-04T09:00:00Z',
        }),
        makeWorkstream({
          id: 'ws_pinned',
          slug: 'standing-cockpit',
          title: 'Standing Cockpit',
          status: 'active',
          pinned: standingPinned,
          updated_at: '2026-01-27T09:00:00Z',
        }),
      ],
    }));
    vi.spyOn(api, 'listTodos').mockResolvedValue({ todos: [] });
    vi.spyOn(api, 'activity').mockResolvedValue({ items: [] });
    vi.spyOn(api, 'listDaily').mockResolvedValue({
      from_date: '2026-01-22',
      to_date: '2026-02-04',
      tz_offset_minutes: 0,
      days: [],
    });
    vi.spyOn(api, 'listAssets').mockResolvedValue({ assets: [] });
    vi.spyOn(api, 'graphOverview').mockResolvedValue({
      nodes: [],
      edges: [],
      init_keys: [],
      domain_counts: {},
    });
    const manageSpy = vi.spyOn(api, 'manageWorkstream').mockImplementation(async (body) => {
      if (body.action === 'unpin') standingPinned = false;
      if (body.action === 'pin') standingPinned = true;
      return { workstream: {} as never };
    });

    render(
      <NowDashboard
        status={makeStatus()}
        refreshTick={0}
        onNavigateTab={vi.fn()}
        onOpenDailyDate={vi.fn()}
        onOpenWorkstream={vi.fn()}
        onOpenMemory={vi.fn()}
      />
    );

    await waitFor(() => {
      expect(screen.getByText('Standing Cockpit')).toBeInTheDocument();
    });
    const titles = screen
      .getAllByRole('button')
      .map((el) => el.textContent)
      .filter((t) => t === 'Standing Cockpit' || t === 'Newer Unpinned Task');
    expect(titles).toEqual(['Standing Cockpit', 'Newer Unpinned Task']);
    expect(screen.getByText('Pinned')).toBeInTheDocument();

    const markDoneButtons = screen.getAllByRole('button', { name: /Mark Done/ });
    expect(markDoneButtons[0]).toBeDisabled();
    expect(markDoneButtons[0]).toHaveAttribute('title', 'Unpin first to mark done');
    expect(markDoneButtons[1]).not.toBeDisabled();

    fireEvent.click(screen.getByRole('button', { name: /^Unpin$/ }));
    await waitFor(() => {
      expect(manageSpy).toHaveBeenCalledWith({ action: 'unpin', slug: 'standing-cockpit' });
      expect(screen.queryByText('Pinned')).not.toBeInTheDocument();
    });

    fireEvent.click(screen.getAllByRole('button', { name: /^Pin$/ })[1]);
    await waitFor(() => {
      expect(manageSpy).toHaveBeenCalledWith({ action: 'pin', slug: 'standing-cockpit' });
      expect(screen.getByText('Pinned')).toBeInTheDocument();
    });
  });

  it('excludes done workstreams from Needs Your Decision and supports inline Clear on workstream blockers', async () => {
    let activeHasBlocker = true;
    let explicitBlocked = true;

    vi.spyOn(api, 'listWorkstreams').mockImplementation(async () => ({
      workstreams: [
        makeWorkstream({
          id: 'ws-done-stale',
          slug: 'done-stale',
          title: 'Finished Stream With Stale Blocker',
          status: 'done',
          blockers_count: 1,
          blocker_preview: 'Old infra outage',
          blocked_todos_count: 1,
        }),
        makeWorkstream({
          id: 'ws-active-note',
          slug: 'active-note',
          title: 'Active Stream With Blocker Note',
          status: 'active',
          blockers_count: activeHasBlocker ? 1 : 0,
          blocker_preview: activeHasBlocker ? 'External CI outage' : '',
        }),
        makeWorkstream({
          id: 'ws-explicit-blocked',
          slug: 'explicit-blocked',
          title: 'Status Blocked Stream',
          status: explicitBlocked ? 'blocked' : 'active',
          blockers_count: 0,
          blocker_preview: '',
          blocked_todos_count: 0,
        }),
      ],
    }));
    vi.spyOn(api, 'listTodos').mockResolvedValue({ todos: [] });
    vi.spyOn(api, 'activity').mockResolvedValue({ items: [] });
    vi.spyOn(api, 'listDaily').mockResolvedValue({
      from_date: '2026-01-22',
      to_date: '2026-02-04',
      tz_offset_minutes: 0,
      days: [],
    });
    vi.spyOn(api, 'listAssets').mockResolvedValue({ assets: [] });
    vi.spyOn(api, 'graphOverview').mockResolvedValue({
      nodes: [],
      edges: [],
      init_keys: [],
      domain_counts: {},
    });
    const manageSpy = vi.spyOn(api, 'manageWorkstream').mockImplementation(async (body) => {
      if (body.slug === 'active-note') activeHasBlocker = false;
      if (body.slug === 'explicit-blocked') explicitBlocked = false;
      return { workstream: {} as never };
    });

    render(
      <NowDashboard
        status={makeStatus()}
        refreshTick={0}
        onNavigateTab={vi.fn()}
        onOpenDailyDate={vi.fn()}
        onOpenWorkstream={vi.fn()}
        onOpenMemory={vi.fn()}
      />
    );

    await waitFor(() => {
      expect(screen.getByText('Needs Your Decision (2)')).toBeInTheDocument();
    });
    expect(screen.queryByText('Old infra outage')).not.toBeInTheDocument();
    expect(screen.getByText('External CI outage')).toBeInTheDocument();
    expect(screen.getByText('Workstream marked blocked')).toBeInTheDocument();

    fireEvent.click(screen.getAllByRole('button', { name: 'done' })[0]);
    expect(screen.getByText('Finished Stream With Stale Blocker')).toBeInTheDocument();
    expect(screen.queryByText(/Blocker: Old infra outage/)).not.toBeInTheDocument();

    fireEvent.click(
      screen.getByRole('button', { name: 'Clear blockers for Active Stream With Blocker Note' })
    );
    await waitFor(() => {
      expect(manageSpy).toHaveBeenCalledWith({
        action: 'update',
        slug: 'active-note',
        blockers: [],
        expected_revision: 'rev-1',
      });
      expect(screen.getByText('Needs Your Decision (1)')).toBeInTheDocument();
    });

    fireEvent.click(
      screen.getByRole('button', { name: 'Clear blockers for Status Blocked Stream' })
    );
    await waitFor(() => {
      expect(manageSpy).toHaveBeenCalledWith({
        action: 'update',
        slug: 'explicit-blocked',
        blockers: [],
        status: 'active',
        expected_revision: 'rev-1',
      });
      expect(screen.getByText(/All clear — no blocked workstreams/)).toBeInTheDocument();
    });
  });

  it('treats archived workstreams as closed across Active, Blocked, Done, and Needs Your Decision', async () => {
    vi.spyOn(api, 'listWorkstreams').mockResolvedValue({
      workstreams: [
        makeWorkstream({
          id: 'ws-archived-stale',
          slug: 'archived-stale',
          title: 'Archived Stream With Historical Blocker',
          status: 'archived',
          blockers_count: 1,
          blocker_preview: 'Historical archived blocker',
          blocked_todos_count: 1,
        }),
      ],
    });
    vi.spyOn(api, 'listTodos').mockResolvedValue({ todos: [] });
    vi.spyOn(api, 'activity').mockResolvedValue({ items: [] });
    vi.spyOn(api, 'listDaily').mockResolvedValue({
      from_date: '2026-01-22',
      to_date: '2026-02-04',
      tz_offset_minutes: 0,
      days: [],
    });
    vi.spyOn(api, 'listAssets').mockResolvedValue({ assets: [] });
    vi.spyOn(api, 'graphOverview').mockResolvedValue({
      nodes: [],
      edges: [],
      init_keys: [],
      domain_counts: {},
    });

    render(
      <NowDashboard
        status={makeStatus()}
        refreshTick={0}
        onNavigateTab={vi.fn()}
        onOpenDailyDate={vi.fn()}
        onOpenWorkstream={vi.fn()}
        onOpenMemory={vi.fn()}
      />
    );

    await waitFor(() => {
      expect(screen.getByText(/All clear — no blocked workstreams/)).toBeInTheDocument();
    });
    expect(screen.queryByText('Archived Stream With Historical Blocker')).not.toBeInTheDocument();
    expect(
      screen.queryByRole('button', { name: /Clear blockers for Archived Stream/ })
    ).not.toBeInTheDocument();

    fireEvent.click(screen.getAllByRole('button', { name: 'blocked' })[0]);
    expect(screen.getByText('No workstreams match this filter.')).toBeInTheDocument();

    fireEvent.click(screen.getAllByRole('button', { name: 'done' })[0]);
    expect(screen.getByText('Archived Stream With Historical Blocker')).toBeInTheDocument();
    expect(screen.getByText('Archived')).toBeInTheDocument();
    expect(screen.queryByText(/Blocker: Historical archived blocker/)).not.toBeInTheDocument();
  });

  it('S7_13 R1: retains selected active workstream ranked > 20 after SSE reorder and handles clear-blockers 409 cleanly', async () => {
    const twentyOne = Array.from({ length: 21 }, (_, idx) =>
      makeWorkstream({
        id: `ws-rank-${idx + 1}`,
        slug: `ws-rank-${idx + 1}`,
        title: `Ranked Stream ${idx + 1}`,
        status: 'active',
        revision: `rev-${idx + 1}`,
        blockers_count: idx === 0 ? 1 : 0,
        blocker_preview: idx === 0 ? 'Pending approval' : '',
      })
    );
    let currentList = twentyOne;
    vi.spyOn(api, 'listWorkstreams').mockImplementation(async () => ({
      workstreams: currentList,
    }));
    vi.spyOn(api, 'listTodos').mockResolvedValue({ todos: [] });
    vi.spyOn(api, 'activity').mockResolvedValue({ items: [] });
    vi.spyOn(api, 'listDaily').mockResolvedValue({
      from_date: '2026-01-22',
      to_date: '2026-02-04',
      tz_offset_minutes: 0,
      days: [],
    });
    vi.spyOn(api, 'listAssets').mockResolvedValue({ assets: [] });
    vi.spyOn(api, 'graphOverview').mockResolvedValue({
      nodes: [],
      edges: [],
      init_keys: [],
      domain_counts: {},
    });
    vi.spyOn(api, 'manageWorkstream').mockRejectedValueOnce(
      new ApiError(409, 'revision_conflict', { error: 'revision_conflict' })
    );

    const { rerender } = render(
      <NowDashboard
        status={makeStatus()}
        refreshTick={0}
        onNavigateTab={vi.fn()}
        onOpenDailyDate={vi.fn()}
        onOpenWorkstream={vi.fn()}
        onOpenMemory={vi.fn()}
      />
    );
    await waitFor(() => expect(screen.getByText(/21 active workstreams/)).toBeInTheDocument());
    fireEvent.click(screen.getByRole('button', { name: /Log note/i }));
    await waitFor(() =>
      expect(screen.getByLabelText('Milestone workstream')).toBeInTheDocument()
    );

    // Select rank-20 workstream, then reorder so it becomes rank-21 via SSE
    const milestoneSelect = screen.getByLabelText('Milestone workstream') as HTMLSelectElement;
    fireEvent.change(milestoneSelect, { target: { value: 'ws-rank-20' } });
    expect(milestoneSelect.value).toBe('ws-rank-20');

    currentList = [...twentyOne.slice(0, 19), twentyOne[20], twentyOne[19]];
    rerender(
      <NowDashboard
        status={makeStatus()}
        refreshTick={1}
        onNavigateTab={vi.fn()}
        onOpenDailyDate={vi.fn()}
        onOpenWorkstream={vi.fn()}
        onOpenMemory={vi.fn()}
      />
    );
    await waitFor(() => {
      expect((screen.getByLabelText('Milestone workstream') as HTMLSelectElement).value).toBe(
        'ws-rank-20'
      );
    });

    // Clear blockers 409 surfaces alert cleanly without unhandled rejection
    fireEvent.click(screen.getByRole('button', { name: /Clear blockers for Ranked Stream 1/ }));
    await waitFor(() => {
      expect(screen.getByRole('alert')).toHaveTextContent(/changed concurrently \(409 Conflict\)/);
    });
  });
});
