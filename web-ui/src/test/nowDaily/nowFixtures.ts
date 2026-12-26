import { vi, type MockInstance } from 'vitest';
import { api } from '../../lib/api';
import type {
  ActivityItem,
  AssetRecord,
  GraphOverviewResponse,
  SessionRecord,
  StatusResponse,
  Todo,
  WorkstreamSummary,
} from '../../types';

export function makeSession(overrides: Partial<SessionRecord> = {}): SessionRecord {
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

export function makeStatus(overrides: Partial<StatusResponse> = {}): StatusResponse {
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

export function makeWorkstream(overrides: Partial<WorkstreamSummary> = {}): WorkstreamSummary {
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

export function makeTodo(overrides: Partial<Todo> = {}): Todo {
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

export function makeActivity(overrides: Partial<ActivityItem> = {}): ActivityItem {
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

export function makeAsset(overrides: Partial<AssetRecord> = {}): AssetRecord {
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

export function makeGraph(
  domains: Record<string, number> = { analytics: 4, storage: 2 }
): GraphOverviewResponse {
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

export interface NowDashboardSpies {
  sampleWorkstreams: WorkstreamSummary[];
  sampleTodos: Todo[];
  sampleActivity: ActivityItem[];
  sampleAssets: AssetRecord[];
  listWorkstreamsSpy: MockInstance<typeof api.listWorkstreams>;
  listTodosSpy: MockInstance<typeof api.listTodos>;
  activitySpy: MockInstance<typeof api.activity>;
  listDailySpy: MockInstance<typeof api.listDaily>;
  graphOverviewSpy: MockInstance<typeof api.graphOverview>;
  listAssetsSpy: MockInstance<typeof api.listAssets>;
  manageTodoSpy: MockInstance<typeof api.manageTodo>;
  createTimelineSpy: MockInstance<typeof api.createTimeline>;
}

export function setupNowDashboardSpies(): NowDashboardSpies {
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

  const listWorkstreamsSpy = vi
    .spyOn(api, 'listWorkstreams')
    .mockResolvedValue({ workstreams: sampleWorkstreams });
  const listTodosSpy = vi.spyOn(api, 'listTodos').mockResolvedValue({ todos: sampleTodos });
  const activitySpy = vi.spyOn(api, 'activity').mockResolvedValue({ items: sampleActivity });
  const listDailySpy = vi
    .spyOn(api, 'listDaily')
    .mockRejectedValue(new Error('fallback to activity'));
  const graphOverviewSpy = vi
    .spyOn(api, 'graphOverview')
    .mockResolvedValue(
      makeGraph({ analytics: 5, storage: 3, workflow: 2, ops: 2, ui: 1, miscA: 1, miscB: 1 })
    );
  const listAssetsSpy = vi.spyOn(api, 'listAssets').mockResolvedValue({ assets: sampleAssets });
  const manageTodoSpy = vi.spyOn(api, 'manageTodo').mockResolvedValue({ todo: makeTodo() });
  const createTimelineSpy = vi
    .spyOn(api, 'createTimeline')
    .mockResolvedValue({ id: 'tl-new', ok: true });

  return {
    sampleWorkstreams,
    sampleTodos,
    sampleActivity,
    sampleAssets,
    listWorkstreamsSpy,
    listTodosSpy,
    activitySpy,
    listDailySpy,
    graphOverviewSpy,
    listAssetsSpy,
    manageTodoSpy,
    createTimelineSpy,
  };
}
