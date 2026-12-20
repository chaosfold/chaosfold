import { describe, it, expect, vi, beforeEach, type MockInstance } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/react';
import { NowDashboard } from './NowDashboard';
import { api, ApiError } from '../lib/api';
import type {
  ActivityItem,
  AssetRecord,
  GraphOverviewResponse,
  SessionRecord,
  StatusResponse,
  Todo,
  WorkstreamSummary,
} from '../types';

function makeSession(overrides: Partial<SessionRecord> = {}): SessionRecord {
  return {
    session_id: 'sess_1234567890abcdef',
    client_name: 'Claude Code',
    cwd: '/workspace/app',
    repo_root: '/workspace',
    bound_workstream_id: null,
    touched_files: ['src/a.ts', 'src/b.ts'],
    last_persisted_at: '2026-01-10T10:00:00Z',
    started_at: '2026-01-10T09:00:00Z',
    last_seen_at: '2026-01-10T10:00:00Z',
    status: 'active',
    ...overrides,
  };
}

function makeStatus(overrides: Partial<StatusResponse> = {}): StatusResponse {
  return {
    app: 'Chaosfold',
    home: '/Users/dev/.chaosfold',
    http_port: 23653,
    replica: {
      replica_id: 'rep_1234567890abcdef',
      device_label: 'workstation-1',
      hw_fingerprint_sha256: 'abc123',
      created_at: '2026-01-01T00:00:00Z',
      schema_v: 5,
    },
    counts: {
      memories: 1200,
      memory_edges: 345,
      workstreams: 7,
      workstream_refs: 28,
      learnings: 14,
      eval_cases: 9,
      assets: 6,
      recipes: 4,
    },
    init_memory_count: 5,
    active_sessions: [
      makeSession({
        session_id: 'sess_aaa111222333',
        client_name: 'Claude Code',
        cwd: '/repo/subpkg',
        repo_root: '/repo',
        touched_files: ['a.ts', 'b.ts'],
      }),
      makeSession({
        session_id: 'sess_bbb111222333',
        client_name: 'Codex CLI',
        cwd: '',
        repo_root: '/fallback/root',
        touched_files: ['c.ts'],
      }),
      makeSession({
        session_id: 'sess_ccc111222333',
        client_name: 'Antigravity',
        cwd: '',
        repo_root: '',
        touched_files: [],
      }),
    ],
    ...overrides,
  };
}

function makeWorkstream(overrides: Partial<WorkstreamSummary> = {}): WorkstreamSummary {
  return {
    id: 'ws-1',
    scope_id: 'personal',
    slug: 'alpha-stream',
    title: 'Alpha Stream',
    status: 'active',
    goal: 'Ship alpha release',
    repo_refs: [],
    revision: 'rev-1',
    created_at: '2026-01-01T00:00:00Z',
    updated_at: '2026-01-15T12:00:00Z',
    refs_count: 3,
    open_todos_count: 2,
    done_todos_count: 1,
    blocked_todos_count: 0,
    blockers_count: 0,
    blocker_preview: '',
    next_step_preview: '',
    stage_preview: '',
    latest_milestone: '',
    latest_milestone_at: null,
    state_bytes: 512,
    has_canvas: true,
    ...overrides,
  };
}

function makeTodo(overrides: Partial<Todo> = {}): Todo {
  return {
    id: 'todo-1',
    scope_id: 'personal',
    workstream_id: 'ws-1',
    title: 'Default todo item',
    description: '',
    status: 'inbox',
    priority: 2,
    due_at: null,
    source: 'user',
    blocker_reason: '',
    tags: [],
    revision: 't-rev-1',
    created_at: '2026-01-10T00:00:00Z',
    updated_at: '2026-01-10T00:00:00Z',
    ...overrides,
  };
}

function makeActivity(overrides: Partial<ActivityItem> = {}): ActivityItem {
  return {
    id: 'act-1',
    source_type: 'timeline',
    kind: 'milestone',
    timestamp: new Date().toISOString(),
    title: 'Shipped v1',
    summary: 'Shipped v1 details',
    entity_ref: 'tl-1',
    workstream_slug: 'alpha-stream',
    status: 'ok',
    ...overrides,
  };
}

function makeAsset(overrides: Partial<AssetRecord> = {}): AssetRecord {
  return {
    id: 'ast-1',
    scope_id: 'personal',
    uri: 'dataset://analytics/metrics-series',
    title: '1m Metrics Series',
    description: 'Minute telemetry series',
    kind: 'parquet_dataset',
    storage_mode: 'external',
    source_url: 's3://analytics/metrics-series/',
    mount_name: 's3:analytics',
    remote_prefix: 'metrics-series/',
    local_blob_sha256: '',
    mime_type: 'application/vnd.apache.parquet',
    byte_size: 4096,
    object_count: 10,
    etag: 'e1',
    schema: {},
    descriptor: {
      granularity: 'collection',
      catalog_status: 'described',
      when_to_use: 'Use for 1m telemetry replays',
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
    verification_status: 'verified',
    revision: 'r1',
    created_at: '2026-01-01T00:00:00Z',
    updated_at: '2026-01-10T00:00:00Z',
    ...overrides,
  };
}

function makeGraph(domains: Record<string, number> = { analytics: 4, storage: 2 }): GraphOverviewResponse {
  const nodes = Object.entries(domains).flatMap(([domain, count], di) =>
    Array.from({ length: count }, (_, idx) => ({
      id: `m-${di}-${idx}`,
      key: `${domain}.node-${idx}`,
      title: `${domain} Node ${idx}`,
      domain,
      layer: 'detailed',
      status: 'active',
      is_init: idx === 0,
      freshness_profile: 'workflow',
      description: 'desc',
      pattern_key: '',
      last_updated_at: '2026-01-10T00:00:00Z',
      load_next_count: 0,
      related_count: 0,
      degree: 1,
      linked_assets_count: 0,
      linked_skills_count: 0,
      aliases: [],
    }))
  );
  return {
    init_keys: nodes.filter((n) => n.is_init).map((n) => n.key),
    domain_counts: domains,
    nodes,
    edges: [],
  };
}

describe('NowDashboard (Execution Cockpit)', () => {
  const todayIso = new Date().toISOString();
  const yesterdayIso = new Date(Date.now() - 86_400_000).toISOString();
  const twoDaysAgoIso = new Date(Date.now() - 2 * 86_400_000).toISOString();

  const sampleWorkstreams: WorkstreamSummary[] = [
    makeWorkstream({
      id: 'ws-1',
      slug: 'alpha-stream',
      title: 'Alpha Stream',
      status: 'active',
      goal: 'Ship alpha',
      latest_milestone: 'Completed release build',
      next_step_preview: 'Run live smoke test',
      refs_count: 3,
      open_todos_count: 2,
      done_todos_count: 3,
    }),
    makeWorkstream({
      id: 'ws-blocked-1',
      slug: 'blocked-stream',
      title: 'Blocked Stream',
      status: 'blocked',
      goal: 'Unblock prod',
      stage_preview: 'Waiting for sign-off',
      blockers_count: 1,
      blocker_preview: 'Need S3 credentials',
      blocked_todos_count: 1,
      open_todos_count: 1,
      done_todos_count: 0,
    }),
    makeWorkstream({
      id: 'ws-blocked-2',
      slug: 'blocked-by-todo',
      title: 'Blocked By Todo Stream',
      status: 'active',
      goal: '',
      blockers_count: 0,
      blocker_preview: '',
      blocked_todos_count: 2,
      open_todos_count: 2,
      done_todos_count: 0,
    }),
    makeWorkstream({
      id: 'ws-paused',
      slug: 'paused-stream',
      title: 'Paused Stream',
      status: 'paused',
      goal: 'Hold until Q2',
      open_todos_count: 0,
      done_todos_count: 0,
    }),
    makeWorkstream({
      id: 'ws-done',
      slug: 'done-stream',
      title: 'Done Stream',
      status: 'done',
      goal: 'Finished migration',
      open_todos_count: 0,
      done_todos_count: 4,
    }),
    makeWorkstream({
      id: 'ws-completed',
      slug: 'completed-stream',
      title: 'Completed Stream',
      status: 'completed',
      goal: '',
      open_todos_count: 0,
      done_todos_count: 0,
    }),
  ];

  const sampleTodos: Todo[] = [
    makeTodo({ id: 't-inbox', workstream_id: 'ws-1', title: 'Inbox P1 task', status: 'inbox', priority: 1, revision: 'r1', source: 'user' }),
    makeTodo({ id: 't-next', workstream_id: null, title: 'Next P2 task', status: 'next', priority: 2, revision: 'r2', source: 'agent' }),
    makeTodo({ id: 't-prog', workstream_id: 'ws-1', title: 'In progress P3 task', status: 'in_progress', priority: 3, revision: 'r3', source: 'agent' }),
    makeTodo({
      id: 't-blocked',
      workstream_id: 'ws-blocked-1',
      title: 'Blocked P1 task',
      status: 'blocked',
      priority: 1,
      revision: 'r4',
      source: 'claude',
      blocker_reason: 'Waiting for API key',
    }),
    makeTodo({
      id: 't-blocked-2',
      workstream_id: null,
      title: 'Blocked without reason',
      status: 'blocked',
      priority: 2,
      revision: 'r4b',
      source: 'codex',
      blocker_reason: '',
    }),
    makeTodo({ id: 't-done', workstream_id: 'ws-done', title: 'Done P2 task', status: 'done', priority: 2, revision: 'r5', source: 'user' }),
    makeTodo({ id: 't-cancelled', workstream_id: null, title: 'Cancelled P3 task', status: 'cancelled', priority: 3, revision: 'r6', source: 'user' }),
  ];

  const sampleActivity: ActivityItem[] = [
    makeActivity({ id: 'a-tl', source_type: 'timeline', kind: 'milestone', timestamp: todayIso, title: 'Released API gateway', workstream_slug: 'alpha-stream' }),
    makeActivity({ id: 'a-learn', source_type: 'learning', kind: 'correction', timestamp: todayIso, title: 'Always flush WAL before close', workstream_slug: '' }),
    makeActivity({ id: 'a-mem', source_type: 'memory', kind: 'upsert', timestamp: todayIso, title: 'Storage WAL Invariants', entity_ref: 'storage.wal.invariants', workstream_slug: 'paused-stream' }),
    makeActivity({ id: 'a-today-4', source_type: 'timeline', kind: 'milestone', timestamp: todayIso, title: 'Fourth event today', workstream_slug: '' }),
    makeActivity({ id: 'a-y1', source_type: 'timeline', kind: 'milestone', timestamp: yesterdayIso, title: 'Yesterday 1', workstream_slug: '' }),
    makeActivity({ id: 'a-y2', source_type: 'timeline', kind: 'milestone', timestamp: yesterdayIso, title: 'Yesterday 2', workstream_slug: '' }),
    makeActivity({ id: 'a-d2', source_type: 'timeline', kind: 'milestone', timestamp: twoDaysAgoIso, title: 'Two days ago 1', workstream_slug: '' }),
    makeActivity({ id: 'a-old', source_type: 'timeline', kind: 'milestone', timestamp: '2020-01-01T00:00:00Z', title: 'Historical event', workstream_slug: '' }),
  ];

  const sampleAssets: AssetRecord[] = [
    makeAsset({ id: 'ast-desc', title: 'Described Asset' }),
    makeAsset({
      id: 'ast-auto',
      title: 'Raw Parquet Dump',
      descriptor: {
        granularity: 'collection',
        catalog_status: 'auto_indexed',
        when_to_use: '',
        not_for: '',
        aliases: [],
        entities: [],
        access_recipe: '',
        coverage: '',
      },
    }),
  ];

  let listWorkstreamsSpy: MockInstance<typeof api.listWorkstreams>;
  let listTodosSpy: MockInstance<typeof api.listTodos>;
  let activitySpy: MockInstance<typeof api.activity>;
  let listDailySpy: MockInstance<typeof api.listDaily>;
  let graphOverviewSpy: MockInstance<typeof api.graphOverview>;
  let listAssetsSpy: MockInstance<typeof api.listAssets>;
  let manageTodoSpy: MockInstance<typeof api.manageTodo>;
  let createTimelineSpy: MockInstance<typeof api.createTimeline>;

  beforeEach(() => {
    vi.restoreAllMocks();
    listWorkstreamsSpy = vi.spyOn(api, 'listWorkstreams').mockResolvedValue({ workstreams: sampleWorkstreams });
    listTodosSpy = vi.spyOn(api, 'listTodos').mockResolvedValue({ todos: sampleTodos });
    activitySpy = vi.spyOn(api, 'activity').mockResolvedValue({ items: sampleActivity });
    listDailySpy = vi.spyOn(api, 'listDaily').mockRejectedValue(new Error('fallback to activity'));
    graphOverviewSpy = vi.spyOn(api, 'graphOverview').mockResolvedValue(
      makeGraph({ analytics: 5, storage: 3, workflow: 2, ops: 2, ui: 1, miscA: 1, miscB: 1 })
    );
    listAssetsSpy = vi.spyOn(api, 'listAssets').mockResolvedValue({ assets: sampleAssets });
    manageTodoSpy = vi.spyOn(api, 'manageTodo').mockResolvedValue({ todo: makeTodo() });
    createTimelineSpy = vi.spyOn(api, 'createTimeline').mockResolvedValue({ id: 'tl-new', ok: true });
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

    // Header & human-only Needs Your Decision (2 blocked todos + 2 blocked workstreams = 4; open P1 todos do NOT trigger P1 urgent / Advance spam)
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
      expect(manageTodoSpy).toHaveBeenCalledWith({
        action: 'update',
        id: 't-blocked',
        status: 'in_progress',
        expected_revision: 'r4',
      })
    );

    // Click blocked workstream card in attention strip (fallback text for 2nd blocked ws without blocker_preview)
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
    listWorkstreamsSpy.mockResolvedValue({ workstreams: [] });
    listTodosSpy.mockResolvedValue({ todos: [] });
    activitySpy.mockResolvedValue({ items: [] });
    graphOverviewSpy.mockResolvedValue({ init_keys: [], domain_counts: {}, nodes: [], edges: [] });
    listAssetsSpy.mockResolvedValue({ assets: [] });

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
    graphOverviewSpy.mockResolvedValue(makeGraph({ analytics: 2 }));
    listWorkstreamsSpy.mockResolvedValue({
      workstreams: [makeWorkstream({ id: 'ws-b', status: 'blocked', blockers_count: 1, blocker_preview: 'Need key' })],
    });
    listTodosSpy.mockResolvedValue({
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
    expect(createTimelineSpy).not.toHaveBeenCalled();

    fireEvent.change(milestoneInput, { target: { value: '  Cut release candidate  ' } });
    fireEvent.keyDown(milestoneInput, { key: 'Escape' });
    expect(createTimelineSpy).not.toHaveBeenCalled();

    fireEvent.click(logButton);
    await waitFor(() => {
      expect(createTimelineSpy).toHaveBeenCalledWith({
        kind: 'milestone',
        summary: 'Cut release candidate',
        workstream_id: undefined,
      });
    });

    fireEvent.change(wsSelect, { target: { value: 'ws-1' } });
    fireEvent.change(milestoneInput, { target: { value: 'Merged storage PR' } });
    fireEvent.keyDown(milestoneInput, { key: 'Enter' });
    await waitFor(() => {
      expect(createTimelineSpy).toHaveBeenCalledWith({
        kind: 'milestone',
        summary: 'Merged storage PR',
        workstream_id: 'ws-1',
      });
    });
    expect(listWorkstreamsSpy).toHaveBeenCalledTimes(3);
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
    // Composer must precede the status filter tablist so creation defaults are never mistaken for list filters
    expect(todoInput.compareDocumentPosition(statusTabs) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();

    fireEvent.click(addButton);
    fireEvent.change(todoInput, { target: { value: '   ' } });
    fireEvent.keyDown(todoInput, { key: 'Enter' });
    expect(manageTodoSpy).not.toHaveBeenCalled();

    fireEvent.change(todoInput, { target: { value: '  Write unit tests  ' } });
    fireEvent.keyDown(todoInput, { key: 'Tab' });
    expect(manageTodoSpy).not.toHaveBeenCalled();

    fireEvent.click(addButton);
    await waitFor(() => {
      expect(manageTodoSpy).toHaveBeenCalledWith({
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
    // Pressing Enter MUST NOT auto-submit
    manageTodoSpy.mockClear();
    fireEvent.keyDown(todoInput, { key: 'Enter' });
    expect(manageTodoSpy).not.toHaveBeenCalled();

    fireEvent.click(addButton);
    await waitFor(() => {
      expect(manageTodoSpy).toHaveBeenCalledWith({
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
    // Duplicate upload deduplicates by blob_file
    fireEvent.change(imgInput, { target: { files: [f1] } });
    await waitFor(() => {
      expect(screen.getAllByText('ui-bug.png').length).toBe(1);
    });
    // Paste second image via clipboard, then remove first image and submit with empty text -> uses pasted.png as title
    const f2 = new File([new Uint8Array([3, 4])], 'pasted.png', { type: 'image/png' });
    fireEvent.paste(todoInput, {
      clipboardData: { items: [{ type: 'image/png', getAsFile: () => f2 }] },
    });
    await waitFor(() => {
      expect(screen.getByText('pasted.png')).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: 'Remove ui-bug.png' }));
    expect(screen.queryByText('ui-bug.png')).not.toBeInTheDocument();

    manageTodoSpy.mockClear();
    fireEvent.click(addButton);
    await waitFor(() => {
      expect(manageTodoSpy).toHaveBeenCalledWith({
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
      manageTodoSpy.mockClear();
      fireEvent.click(screen.getAllByTitle(c.titleAttr)[0]);
      await waitFor(() => {
        expect(manageTodoSpy).toHaveBeenCalledWith({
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

  it('preserves unsaved todo draft and active filters across live SSE refreshTick bumps', async () => {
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

    const todoInput = screen.getByPlaceholderText('Add an actionable next step or blocker…');
    const wsSearch = screen.getByPlaceholderText(/Filter workstreams by title/);
    fireEvent.change(todoInput, { target: { value: 'Unsaved draft todo' } });
    fireEvent.change(screen.getByLabelText('New todo priority'), { target: { value: '1' } });
    fireEvent.change(wsSearch, { target: { value: 'Alpha' } });
    fireEvent.click(screen.getAllByRole('button', { name: 'done' })[1]);
    expect(screen.getByText('Done P2 task')).toBeInTheDocument();

    // Simulate live background SSE mutation arriving while user is typing/filtering AND editing an existing Todo inline
    fireEvent.click(screen.getAllByRole('button', { name: 'open' })[0]);
    fireEvent.click(screen.getByRole('button', { name: 'Edit todo Next P2 task' }));
    fireEvent.change(screen.getByLabelText('Edit todo title'), { target: { value: '   ' } });
    fireEvent.click(screen.getByRole('button', { name: 'Save todo changes' }));
    expect(manageTodoSpy).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    expect(screen.queryByLabelText('Edit todo title')).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: 'Edit todo Next P2 task' }));
    fireEvent.change(screen.getByLabelText('Edit todo title'), {
      target: { value: 'Unsaved inline edited title' },
    });
    fireEvent.change(screen.getByLabelText('Edit todo description'), {
      target: { value: 'Inline note preserved across SSE' },
    });
    fireEvent.change(screen.getByLabelText('Edit todo priority'), {
      target: { value: '1' },
    });
    fireEvent.click(screen.getAllByRole('button', { name: 'all' })[1]);

    listTodosSpy.mockResolvedValueOnce({
      todos: [
        ...sampleTodos,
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
    // Descriptions are hidden by default (concise summary only) and expand/collapse when clicked!
    expect(screen.queryByText('Open expandable note')).not.toBeInTheDocument();
    expect(screen.queryByText('Rendered todo description')).not.toBeInTheDocument();
    fireEvent.click(screen.getByText('Fresh SSE open task'));
    expect(screen.getByText('Open expandable note')).toBeInTheDocument();
    fireEvent.click(screen.getByText('Fresh SSE open task'));
    expect(screen.queryByText('Open expandable note')).not.toBeInTheDocument();
    fireEvent.click(screen.getByText('Fresh SSE done task'));
    expect(screen.getByText('Rendered todo description')).toBeInTheDocument();
    expect(todoInput).toHaveValue('Unsaved draft todo');
    expect(screen.getByLabelText('New todo priority')).toHaveDisplayValue('Priority: P1 Urgent');
    expect(wsSearch).toHaveValue('Alpha');
    expect(screen.getByLabelText('Edit todo title')).toHaveValue('Unsaved inline edited title');

    // Save inline edit hits 409 once -> triggers onConflictReload without closing modal, then succeeds on Overwrite
    manageTodoSpy.mockRejectedValueOnce(new ApiError(409, 'Revision mismatch'));
    fireEvent.click(screen.getByRole('button', { name: 'Save todo changes' }));
    await waitFor(() => {
      expect(screen.getByRole('alert')).toHaveTextContent(/409 Conflict/i);
    });
    expect(screen.getByLabelText('Edit todo title')).toHaveValue('Unsaved inline edited title');

    fireEvent.click(screen.getByRole('button', { name: 'Overwrite with My Draft' }));
    await waitFor(() => {
      expect(manageTodoSpy).toHaveBeenLastCalledWith({
        action: 'update',
        id: 't-next',
        title: 'Unsaved inline edited title',
        description: 'Inline note preserved across SSE',
        priority: 1,
        expected_revision: 'r2',
      });
    });

    fireEvent.click(screen.getByRole('button', { name: 'Delete todo Cancelled P3 task' }));
    await waitFor(() => {
      expect(manageTodoSpy).toHaveBeenCalledWith({
        action: 'delete',
        id: 't-cancelled',
      });
    });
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
    listWorkstreamsSpy.mockResolvedValue({
      workstreams: [wsWithAllDone, ...sampleWorkstreams],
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

    // Completed workstreams are excluded from New Todo & Milestone workstream dropdowns
    const todoWsOptions = Array.from(
      (screen.getByLabelText('New todo workstream') as HTMLSelectElement).options
    ).map((o) => o.text);
    expect(todoWsOptions).toContain('alpha-stream');
    expect(todoWsOptions).not.toContain('done-stream');
    expect(todoWsOptions).not.toContain('completed-stream');

    // 1. Workstream with 0 open todos (9/9 todos) marks done immediately in 1 click without prompt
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
      expect(listWorkstreamsSpy).toHaveBeenCalledTimes(3);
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

  it('renders workstreams and todos immediately without waiting for slow graphOverview or listAssets, excludes skill bundles, and aborts in-flight fetches on unmount', async () => {
    let resolveGraph!: (v: GraphOverviewResponse) => void;
    let rejectAssets!: (err: Error) => void;
    const pendingGraph = new Promise<GraphOverviewResponse>((res) => {
      resolveGraph = res;
    });
    const pendingAssets = new Promise<{ assets: AssetRecord[] }>((_, rej) => {
      rejectAssets = rej;
    });

    graphOverviewSpy.mockReturnValueOnce(pendingGraph);
    listAssetsSpy.mockReturnValueOnce(pendingAssets);

    const { unmount } = render(
      <NowDashboard
        status={makeStatus()}
        refreshTick={0}
        onNavigateTab={vi.fn()}
        onOpenWorkstream={vi.fn()}
        onOpenMemory={vi.fn()}
      />
    );

    // Primary execution cards render immediately while graphOverview & listAssets are still pending!
    await waitFor(() => {
      expect(screen.getByText('Alpha Stream')).toBeInTheDocument();
      expect(screen.getByText('Next P2 task')).toBeInTheDocument();
    });

    expect(listAssetsSpy).toHaveBeenCalledWith(
      { limit: 100, exclude_skills: true },
      expect.objectContaining({ signal: expect.any(AbortSignal) })
    );
    const capturedSignal = listAssetsSpy.mock.calls[0]?.[1]?.signal as AbortSignal;
    expect(capturedSignal.aborted).toBe(false);

    // Unmount (e.g., switching workspace in Chrome/Safari) aborts in-flight requests and ignores late settlements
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
    listTodosSpy.mockResolvedValue({ todos: [olderP1, newerP2] });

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
    const recentBtn = Array.from(sortGroup.querySelectorAll('button')).find((b) => b.textContent === 'Recent')!;
    const prioBtn = Array.from(sortGroup.querySelectorAll('button')).find((b) => b.textContent === 'Priority')!;

    // Default: Recent (newest on top -> Newest Normal P2 precedes Older Urgent P1)
    expect(recentBtn).toHaveAttribute('aria-pressed', 'true');
    expect(prioBtn).toHaveAttribute('aria-pressed', 'false');
    expect(
      screen.getByText('Newest Normal P2 Todo').compareDocumentPosition(screen.getByText('Older Urgent P1 Todo')) &
        Node.DOCUMENT_POSITION_FOLLOWING
    ).toBeTruthy();

    // Switch to Priority -> Older Urgent P1 moves above Newest Normal P2
    fireEvent.click(prioBtn);
    expect(prioBtn).toHaveAttribute('aria-pressed', 'true');
    expect(recentBtn).toHaveAttribute('aria-pressed', 'false');
    expect(
      screen.getByText('Older Urgent P1 Todo').compareDocumentPosition(screen.getByText('Newest Normal P2 Todo')) &
        Node.DOCUMENT_POSITION_FOLLOWING
    ).toBeTruthy();

    // Live SSE refreshTick must preserve active Priority sort mode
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
      expect(listTodosSpy).toHaveBeenCalledTimes(2);
    });
    expect(prioBtn).toHaveAttribute('aria-pressed', 'true');
    expect(
      screen.getByText('Older Urgent P1 Todo').compareDocumentPosition(screen.getByText('Newest Normal P2 Todo')) &
        Node.DOCUMENT_POSITION_FOLLOWING
    ).toBeTruthy();

    // Switch back to Recent -> Newest Normal P2 returns to top
    fireEvent.click(recentBtn);
    expect(recentBtn).toHaveAttribute('aria-pressed', 'true');
    expect(
      screen.getByText('Newest Normal P2 Todo').compareDocumentPosition(screen.getByText('Older Urgent P1 Todo')) &
        Node.DOCUMENT_POSITION_FOLLOWING
    ).toBeTruthy();
  });

  it('filters todos by exact tod_* ID and copies ID while preserving filter across SSE refreshTick', async () => {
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
    listTodosSpy.mockResolvedValue({ todos: [targetTodo, otherTodo] });
    const writeText = vi.fn().mockResolvedValue(undefined);
    vi.stubGlobal('navigator', { clipboard: { writeText } });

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

    const filterInput = screen.getByLabelText('Filter todos');
    fireEvent.change(filterInput, { target: { value: 'tod_01DEMO00000000000000000001' } });
    expect(screen.getByText('checkout_api BatchFetch parallel read')).toBeInTheDocument();
    expect(screen.queryByText('Rotate staging TLS certs')).not.toBeInTheDocument();

    // Click ID badge copies exact ID
    const copyBtn = screen.getByLabelText('Copy todo ID tod_01DEMO00000000000000000001');
    fireEvent.click(copyBtn);
    expect(writeText).toHaveBeenCalledWith('tod_01DEMO00000000000000000001');
    expect(copyBtn).toHaveTextContent('tod_01DEMO00000000000000000001 · copied');

    // Live SSE refreshTick preserves active todo filter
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
      expect(listTodosSpy).toHaveBeenCalledTimes(2);
    });
    expect(filterInput).toHaveValue('tod_01DEMO00000000000000000001');
    expect(screen.queryByText('Rotate staging TLS certs')).not.toBeInTheDocument();
    vi.unstubAllGlobals();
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
    listTodosSpy.mockResolvedValue({ todos: [linkedTodo, standaloneTodo] });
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
    const flatBtn = Array.from(groupBar.querySelectorAll('button')).find((b) => b.textContent === 'Flat')!;
    const byStreamBtn = Array.from(groupBar.querySelectorAll('button')).find((b) => b.textContent === 'By Stream')!;

    expect(flatBtn).toHaveAttribute('aria-pressed', 'true');
    expect(byStreamBtn).toHaveAttribute('aria-pressed', 'false');

    // Switch to By Stream -> shows collapsible Workstream group & Standalone group
    fireEvent.click(byStreamBtn);
    expect(byStreamBtn).toHaveAttribute('aria-pressed', 'true');
    expect(screen.getByText('Standalone')).toBeInTheDocument();

    // Open workstream link from group header
    fireEvent.click(screen.getByRole('button', { name: /alpha-stream →/i }));
    expect(onOpenWorkstream).toHaveBeenCalledWith('alpha-stream', 'overview');

    // Collapse the Standalone group -> hides its child todo
    const standaloneToggle = screen.getByText('Standalone').closest('button')!;
    expect(standaloneToggle).toHaveAttribute('aria-expanded', 'true');
    fireEvent.click(standaloneToggle);
    expect(standaloneToggle).toHaveAttribute('aria-expanded', 'false');
    expect(screen.queryByText('Standalone ops task')).not.toBeInTheDocument();
    expect(screen.getByText('Linked stream task')).toBeInTheDocument();

    // Live SSE refreshTick preserves By Stream mode & collapsed group state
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
    expect(byStreamBtn).toHaveAttribute('aria-pressed', 'true');
    expect(screen.queryByText('Standalone ops task')).not.toBeInTheDocument();

    // Switch back to Flat -> shows both todos flat again
    fireEvent.click(flatBtn);
    expect(flatBtn).toHaveAttribute('aria-pressed', 'true');
    expect(screen.getByText('Standalone ops task')).toBeInTheDocument();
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

    // Explicit search reveals tucked child workstream
    fireEvent.change(
      screen.getByPlaceholderText('Filter workstreams by title, slug, stage, or next step…'),
      { target: { value: 'Hidden Planned W2' } }
    );
    expect(screen.getByText('Hidden Planned W2')).toBeInTheDocument();
  });

  it('opens Todo Markdown document modal from Now summary preview, preserves it across SSE, and navigates to linked workstream', async () => {
    const onOpenWorkstream = vi.fn();
    const longMd =
      '# Now Todo Architecture\n\n' +
      'Detailed rationale for keeping inline todo cards concise while opening full Markdown docs on demand. '.repeat(
        3
      );
    vi.spyOn(api, 'listWorkstreams').mockResolvedValue({
      workstreams: [makeWorkstream({ id: 'ws_now_md', slug: 'now-md-stream', title: 'Now MD Stream' })],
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

    // Live SSE refreshTick preserves open modal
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

    // Clicking linked workstream badge inside modal closes modal and navigates
    const dialog = screen.getByRole('dialog');
    const wsLink = Array.from(dialog.querySelectorAll('button')).find((b) =>
      b.textContent?.includes('now-md-stream')
    )!;
    fireEvent.click(wsLink);
    expect(onOpenWorkstream).toHaveBeenCalledWith('now-md-stream', 'overview');
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();

    // Also test standalone (no workstream_id) todo modal -> flip to Edit mode with attachment -> save & close
    const manageTodoSpy = vi.spyOn(api, 'manageTodo').mockResolvedValue({
      todo: makeTodo({ id: 'tod_now_unlinked' }),
    });
    const att = {
      blob_file: 'now-edit-att.png',
      filename: 'now-edit-att.png',
      mime_type: 'image/png',
      byte_size: 96,
    };
    vi.spyOn(api, 'uploadTodoImage').mockResolvedValueOnce({ attachment: att });
    fireEvent.click(screen.getByRole('button', { name: 'Standalone Markdown Task' }));
    fireEvent.click(
      screen.getByRole('button', { name: 'View markdown document for Standalone Markdown Task' })
    );
    expect(screen.getByRole('heading', { name: 'Standalone Notes' })).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Edit todo from document modal' }));
    expect(screen.getByText('Live Preview')).toBeInTheDocument();
    fireEvent.change(screen.getByLabelText('Upload edited todo image'), {
      target: { files: [new File([new Uint8Array([1])], 'now-edit-att.png', { type: 'image/png' })] },
    });
    await waitFor(() => {
      expect(screen.getByText('now-edit-att.png')).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: 'Save todo changes' }));
    await waitFor(() => {
      expect(manageTodoSpy).toHaveBeenCalledWith(
        expect.objectContaining({
          action: 'update',
          id: 'tod_now_unlinked',
          attachments: [att],
        })
      );
    });
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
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

    // Click handling workstream pill directly on the Now todo card
    fireEvent.click(screen.getByRole('button', { name: 'Open handling workstream campaign-w1' }));
    expect(onOpenWorkstream).toHaveBeenCalledWith('campaign-w1', 'overview');

    // Open modal for claimed Master todo -> handler pill inside modal also navigates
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
    listDailySpy.mockResolvedValue({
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

    // Tooltip includes breakdown for active day and plain label for quiet/empty-counts day
    const peakTile = screen.getByRole('button', { name: `Inspect ${d0} (100 events)` });
    expect(peakTile).toHaveAttribute('title', `${d0}: 100 events (60 timeline · 40 session)`);
    const quietTile = screen.getByRole('button', { name: `Inspect ${localYmd(2)} (0 events)` });
    expect(quietTile).toHaveAttribute('title', `${localYmd(2)}: 0 events`);
    fireEvent.click(peakTile);
    expect(onOpenDailyDate).toHaveBeenCalledWith(d0);

    // Active Agents auto-collapses >6 items, promotes active-edits session first, and expands/collapses across SSE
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

    // Live SSE refreshTick preserves expanded Active Agents state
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
      expect(listDailySpy.mock.calls.length).toBeGreaterThanOrEqual(2);
    });
    expect(screen.getByText(/\/workspace\/idle-proj-0 · 0 edits/)).toBeInTheDocument();

    // Collapse back via Show fewer button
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
    // Pinned card renders BEFORE newer unpinned card, displays Pinned pill, and disables its Mark Done button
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

    // Unpin Standing Cockpit -> Mark Done becomes enabled
    fireEvent.click(screen.getByRole('button', { name: /^Unpin$/ }));
    await waitFor(() => {
      expect(manageSpy).toHaveBeenCalledWith({ action: 'unpin', slug: 'standing-cockpit' });
      expect(screen.queryByText('Pinned')).not.toBeInTheDocument();
    });

    // Pin again -> calls action: 'pin'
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

    // Done stream with stale blocker is excluded (count = 2, not 3)
    await waitFor(() => {
      expect(screen.getByText('Needs Your Decision (2)')).toBeInTheDocument();
    });
    expect(screen.queryByText('Old infra outage')).not.toBeInTheDocument();
    expect(screen.getByText('External CI outage')).toBeInTheDocument();
    expect(screen.getByText('Workstream marked blocked')).toBeInTheDocument();

    // Switching to Done filter shows Done pill and hides stale Blocker banner
    fireEvent.click(screen.getAllByRole('button', { name: 'done' })[0]);
    expect(screen.getByText('Finished Stream With Stale Blocker')).toBeInTheDocument();
    expect(screen.queryByText(/Blocker: Old infra outage/)).not.toBeInTheDocument();

    // Clear active workstream blocker note -> sends blockers: [] without overriding status
    fireEvent.click(
      screen.getByRole('button', { name: 'Clear blockers for Active Stream With Blocker Note' })
    );
    await waitFor(() => {
      expect(manageSpy).toHaveBeenCalledWith({
        action: 'update',
        slug: 'active-note',
        blockers: [],
      });
      expect(screen.getByText('Needs Your Decision (1)')).toBeInTheDocument();
    });

    // Clear status=blocked workstream -> sends blockers: [] + status: 'active' -> banner flips to All clear
    fireEvent.click(
      screen.getByRole('button', { name: 'Clear blockers for Status Blocked Stream' })
    );
    await waitFor(() => {
      expect(manageSpy).toHaveBeenCalledWith({
        action: 'update',
        slug: 'explicit-blocked',
        blockers: [],
        status: 'active',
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

    // Blocked tab excludes archived workstreams
    fireEvent.click(screen.getAllByRole('button', { name: 'blocked' })[0]);
    expect(screen.getByText('No workstreams match this filter.')).toBeInTheDocument();

    // Done tab includes archived workstreams with an Archived pill and hides stale blocker banner
    fireEvent.click(screen.getAllByRole('button', { name: 'done' })[0]);
    expect(screen.getByText('Archived Stream With Historical Blocker')).toBeInTheDocument();
    expect(screen.getByText('Archived')).toBeInTheDocument();
    expect(screen.queryByText(/Blocker: Historical archived blocker/)).not.toBeInTheDocument();
  });
});
