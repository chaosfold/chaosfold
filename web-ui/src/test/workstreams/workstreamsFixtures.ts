import type {
  GraphOverviewNode,
  LearningRecord,
  TimelineEvent,
  Todo,
  Workstream,
  WorkstreamRef,
  WorkstreamRefMeta,
  WorkstreamSummary,
} from '../../types';

export function makeSummary(overrides: Partial<WorkstreamSummary> = {}): WorkstreamSummary {
  return {
    id: 'ws-alpha',
    scope_id: 'scope-1',
    slug: 'alpha',
    title: 'Alpha Stream',
    status: 'active',
    goal: 'Build alpha system',
    repo_refs: [],
    revision: 'rev-1',
    created_at: '2026-01-14T00:00:00Z',
    updated_at: '2026-01-16T12:00:00Z',
    refs_count: 5,
    open_todos_count: 2,
    done_todos_count: 1,
    blocked_todos_count: 0,
    blockers_count: 0,
    blocker_preview: '',
    next_step_preview: '',
    stage_preview: '',
    latest_milestone: '',
    latest_milestone_at: null,
    state_bytes: 1024,
    has_canvas: true,
    ...overrides,
  };
}

export function makeWorkstream(overrides: Partial<Workstream> = {}): Workstream {
  return {
    id: 'ws-alpha',
    scope_id: 'scope-1',
    slug: 'alpha',
    title: 'Alpha Stream',
    status: 'active',
    goal: 'Build alpha platform',
    current_state: '# Status\n\n- Living state markdown.\n- Phase 2 active.',
    decisions: ['Use Vitest', 'Keep strict typing'],
    blockers: ['Waiting on dataset'],
    open_questions: ['Should we cache results?'],
    next_steps: ['Write unit tests', 'Verify coverage'],
    touched_files: ['src/components/WorkstreamsView.tsx', 'src/components/WorkstreamCanvas.tsx'],
    repo_refs: [],
    canvas_layout: {},
    revision: 'rev-1',
    created_at: '2026-01-14T00:00:00Z',
    updated_at: '2026-01-16T12:00:00Z',
    ...overrides,
  };
}

export function makeRefMeta(overrides: Partial<WorkstreamRefMeta> = {}): WorkstreamRefMeta {
  return {
    id: 'ref-1',
    workstream_id: 'ws-alpha',
    name: 'architecture-overview.md',
    description: 'System architecture reference',
    kind: 'markdown',
    content_bytes: 2048,
    created_at: '2026-01-14T00:00:00Z',
    updated_at: '2026-01-15T00:00:00Z',
    ...overrides,
  };
}

export function makeRef(overrides: Partial<WorkstreamRef> = {}): WorkstreamRef {
  return {
    ...makeRefMeta(),
    content_md: '# Design Doc\n\nPreserved markdown body.',
    metadata: {
      frontmatter: {
        description: 'Omitted from chips',
        owner: 'platform',
        stage: 'approved',
      },
    },
    ...overrides,
  };
}

export function makeTodo(overrides: Partial<Todo> = {}): Todo {
  return {
    id: 'todo-1',
    scope_id: 'scope-1',
    workstream_id: 'ws-alpha',
    title: 'Implement tests',
    description: '',
    status: 'next',
    priority: 1,
    due_at: null,
    source: 'user',
    blocker_reason: '',
    tags: [],
    revision: 't-rev-1',
    created_at: '2026-01-15T00:00:00Z',
    updated_at: '2026-01-15T00:00:00Z',
    ...overrides,
  };
}

export function makeLearning(overrides: Partial<LearningRecord> = {}): LearningRecord {
  return {
    id: 'learn-1',
    scope_id: 'scope-1',
    external_dl_id: 'DL-20260116-0001',
    timestamp: '2026-01-16T10:00:00Z',
    source_workstream_id: 'ws-alpha',
    source_slug: 'alpha',
    source_sections: 'Decisions',
    learning_type: 'workflow',
    pattern_key: 'test.pattern',
    summary: 'Always verify edge cases',
    details: 'Detailed explanation',
    why_reusable: 'Applies broadly',
    suggested_targets: ['memory.testing.guide'],
    related_files: ['src/edge.ts'],
    see_also: '',
    status: 'new',
    promoted_memory_ids: [],
    ...overrides,
  };
}

export function makeTimelineEvent(overrides: Partial<TimelineEvent> = {}): TimelineEvent {
  return {
    id: 'tml-1',
    scope_id: 'scope-1',
    timestamp: '2026-01-17T08:00:00Z',
    workstream_id: 'ws-alpha',
    todo_id: null,
    kind: 'milestone',
    summary: 'Shipped connection pool tuning',
    details: 'Reduced staging p99 latency under peak traffic.',
    files: ['services/gateway/src/pool.rs'],
    commit_sha: 'a1b2c3d4e5f60',
    ...overrides,
  };
}

export function makeGraphNode(overrides: Partial<GraphOverviewNode> = {}): GraphOverviewNode {
  return {
    id: 'mem-1',
    key: 'alpha.architecture',
    title: 'Alpha Platform Architecture',
    domain: 'alpha',
    layer: 'abstract',
    status: 'active',
    is_init: true,
    freshness_profile: 'conceptual',
    description: 'Core architecture for alpha platform',
    pattern_key: 'alpha.arch',
    last_updated_at: '2026-01-16T00:00:00Z',
    load_next_count: 1,
    related_count: 0,
    degree: 1,
    linked_assets_count: 0,
    linked_skills_count: 0,
    aliases: [],
    ...overrides,
  };
}
