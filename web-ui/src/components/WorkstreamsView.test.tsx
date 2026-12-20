import { describe, it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/react';
import { WorkstreamsView } from './WorkstreamsView';
import { api, ApiError } from '../lib/api';
import type {
  GraphOverviewNode,
  LearningRecord,
  TimelineEvent,
  Todo,
  Workstream,
  WorkstreamRef,
  WorkstreamRefMeta,
  WorkstreamSummary,
} from '../types';

function makeSummary(overrides: Partial<WorkstreamSummary> = {}): WorkstreamSummary {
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

function makeWorkstream(overrides: Partial<Workstream> = {}): Workstream {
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

function makeRefMeta(overrides: Partial<WorkstreamRefMeta> = {}): WorkstreamRefMeta {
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

function makeRef(overrides: Partial<WorkstreamRef> = {}): WorkstreamRef {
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

function makeTodo(overrides: Partial<Todo> = {}): Todo {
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

function makeLearning(overrides: Partial<LearningRecord> = {}): LearningRecord {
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

function makeTimelineEvent(overrides: Partial<TimelineEvent> = {}): TimelineEvent {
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

function makeGraphNode(overrides: Partial<GraphOverviewNode> = {}): GraphOverviewNode {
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

describe('WorkstreamsView', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
    vi.spyOn(api, 'graphOverview').mockResolvedValue({
      init_keys: [],
      domain_counts: {},
      nodes: [],
      edges: [],
    });
  });

  it('shows empty placeholder when list is empty and selects initialSlug when populated on refresh', async () => {
    const listSpy = vi.spyOn(api, 'listWorkstreams').mockResolvedValueOnce({ workstreams: [] });
    const detailSpy = vi.spyOn(api, 'getWorkstreamDetail').mockResolvedValue({
      workstream: makeWorkstream({ id: 'ws-beta', slug: 'beta', title: 'Beta Stream' }),
      refs_total: 0,
      refs_preview: [],
      todos: [],
      learnings: [],
      learnings_total: 0,
      timeline: [],
    });

    const { rerender } = render(
      <WorkstreamsView refreshTick={0} onOpenMemory={vi.fn()} />
    );

    await waitFor(() => {
      expect(listSpy).toHaveBeenCalledTimes(1);
    });
    expect(
      screen.getByText(/Select a workstream to explore its goal/i)
    ).toBeInTheDocument();

    listSpy.mockResolvedValueOnce({
      workstreams: [
        makeSummary({ id: 'ws-alpha', slug: 'alpha', title: 'Alpha Stream' }),
        makeSummary({ id: 'ws-beta', slug: 'beta', title: 'Beta Stream' }),
      ],
    });

    const onSelectWs = vi.fn();
    rerender(
      <WorkstreamsView
        initialSlug="beta"
        initialMode="overview"
        refreshTick={1}
        onSelectWorkstream={onSelectWs}
        onOpenMemory={vi.fn()}
      />
    );

    await waitFor(() => {
      expect(detailSpy).toHaveBeenCalledWith('beta');
      expect(screen.getByRole('heading', { name: 'Beta Stream' })).toBeInTheDocument();
    });
    expect(onSelectWs).toHaveBeenCalledWith('beta', 'overview');
  });

  it('filters by slug/title/goal, sorts by recent vs refs, handles graphOverview error, and switches selection', async () => {
    vi.spyOn(api, 'graphOverview').mockRejectedValueOnce(new Error('offline'));
    const summaries: WorkstreamSummary[] = [
      makeSummary({
        id: 'ws-alpha',
        slug: 'alpha-slug',
        title: 'Alpha Stream',
        goal: 'Alpha primary goal',
        updated_at: '2026-01-16T12:00:00Z',
        refs_count: 2,
        has_canvas: true,
        open_todos_count: 3,
      }),
      makeSummary({
        id: 'ws-beta',
        slug: 'beta-slug',
        title: 'Beta Stream',
        goal: '',
        updated_at: '2026-01-14T12:00:00Z',
        refs_count: 25,
        has_canvas: false,
        open_todos_count: 0,
      }),
      makeSummary({
        id: 'ws-gamma',
        slug: 'gamma-slug',
        title: 'UniqueGammaTitle',
        goal: 'SearchableGoalPhrase',
        updated_at: '2026-01-17T12:00:00Z',
        refs_count: 8,
        has_canvas: false,
        open_todos_count: 1,
      }),
    ];

    vi.spyOn(api, 'listWorkstreams').mockResolvedValue({ workstreams: summaries });
    const detailSpy = vi.spyOn(api, 'getWorkstreamDetail').mockImplementation(async (slug) => ({
      workstream: makeWorkstream({
        id: `id-${slug}`,
        slug,
        title: slug === 'beta-slug' ? 'Beta Stream' : 'Alpha Stream',
        goal: slug === 'beta-slug' ? '' : 'Alpha primary goal',
        current_state: slug === 'beta-slug' ? '' : '# Notes\nDirect body text.',
      }),
      refs_total: 0,
      refs_preview: [],
      todos: [],
      learnings: [],
      learnings_total: 0,
    }));

    const { container } = render(
      <WorkstreamsView refreshTick={0} onOpenMemory={vi.fn()} />
    );

    await waitFor(() => {
      expect(detailSpy).toHaveBeenCalledWith('alpha-slug');
    });

    expect(screen.getByText('Workstreams (3)')).toBeInTheDocument();
    expect(screen.getByText('board')).toBeInTheDocument();
    expect(screen.getByText('3 todo')).toBeInTheDocument();
    expect(screen.getByText('beta-slug')).toBeInTheDocument();

    const getSidebarTitles = () =>
      Array.from(container.querySelectorAll('aside .space-y-1 button .font-semibold')).map(
        (el) => el.textContent
      );

    expect(getSidebarTitles()).toEqual(['UniqueGammaTitle', 'Alpha Stream', 'Beta Stream']);

    fireEvent.click(screen.getByRole('button', { name: 'Most references' }));
    expect(getSidebarTitles()).toEqual(['Beta Stream', 'UniqueGammaTitle', 'Alpha Stream']);

    fireEvent.click(screen.getByRole('button', { name: 'Recently updated' }));
    expect(getSidebarTitles()).toEqual(['UniqueGammaTitle', 'Alpha Stream', 'Beta Stream']);

    const filterInput = screen.getByPlaceholderText('Filter workstreams…');
    fireEvent.change(filterInput, { target: { value: 'beta-slug' } });
    expect(getSidebarTitles()).toEqual(['Beta Stream']);

    fireEvent.change(filterInput, { target: { value: 'UniqueGammaTitle' } });
    expect(getSidebarTitles()).toEqual(['UniqueGammaTitle']);

    fireEvent.change(filterInput, { target: { value: 'SearchableGoalPhrase' } });
    expect(getSidebarTitles()).toEqual(['UniqueGammaTitle']);

    fireEvent.change(filterInput, { target: { value: 'no-match-xyz' } });
    expect(screen.getByText('Workstreams (0)')).toBeInTheDocument();

    fireEvent.change(filterInput, { target: { value: '' } });

    // Select beta-slug (empty goal + empty current_state fallbacks)
    fireEvent.click(screen.getByText('Beta Stream').closest('button')!);
    await waitFor(() => {
      expect(detailSpy).toHaveBeenCalledWith('beta-slug');
      expect(screen.getByText(/No goal written yet/)).toBeInTheDocument();
      expect(screen.getByText(/No active state summary recorded yet/)).toBeInTheDocument();
    });
  });

  it('renders Goal, Linked Memories, Key Docs (top-level & fallback), Done/Doing/Next, Full State Doc toggle, and Iteration Timeline filters/sort/expand', async () => {
    const onOpenMemory = vi.fn();
    vi.spyOn(api, 'graphOverview').mockResolvedValue({
      init_keys: ['alpha.architecture'],
      domain_counts: { alpha: 2, other: 1 },
      nodes: [
        makeGraphNode({
          id: 'm1',
          key: 'alpha.architecture',
          title: 'Alpha Platform Architecture',
          description: 'Core architecture for alpha-platform',
        }),
        makeGraphNode({
          id: 'm2',
          key: 'alpha.testing',
          title: 'Alpha Testing Guide',
          description: 'Alpha verification checklist',
        }),
        makeGraphNode({
          id: 'm4',
          key: 'alpha.ops',
          title: 'Alpha Ops Runbook',
          description: 'Alpha deployment operations',
        }),
        makeGraphNode({
          id: 'm5',
          key: 'alpha.perf',
          title: 'Alpha Latency Benchmarks',
          description: 'Alpha query latency notes',
        }),
        makeGraphNode({
          id: 'm3',
          key: 'unrelated.node',
          title: 'Unrelated Topic',
          description: 'Nothing in common',
        }),
      ],
      edges: [],
    });

    const wsFull = makeWorkstream({
      slug: 'alpha-platform',
      title: 'Alpha Platform',
      goal: 'Build alpha platform with full verification',
      current_state: '# Status\n\n- **Phase 4** live verified.\n- Ready for Phase 5.',
      decisions: ['Adopted embedded SQL engine'],
      blockers: ['Waiting on token'],
      next_steps: ['Launch Phase 5'],
      open_questions: ['Default sort order?'],
      touched_files: ['src/a.ts'],
    });
    const wsEmpty = makeWorkstream({
      slug: 'empty-ws',
      title: 'Empty WS',
      goal: 'Simple notes',
      current_state: '# Notes\nPlain summary line.',
      decisions: undefined,
      blockers: undefined,
      next_steps: undefined,
      open_questions: undefined,
      touched_files: undefined,
    });

    vi.spyOn(api, 'listWorkstreams').mockResolvedValue({
      workstreams: [
        makeSummary({ id: 'ws-1', slug: 'alpha-platform', title: 'Alpha Platform' }),
        makeSummary({ id: 'ws-2', slug: 'empty-ws', title: 'Empty WS' }),
      ],
    });
    vi.spyOn(api, 'getWorkstreamDetail').mockImplementation(async (slug) => {
      if (slug === 'empty-ws') {
        return {
          workstream: wsEmpty,
          refs_total: 1,
          refs_preview: [
            makeRefMeta({
              id: 'r-phase',
              name: 'phase1-notes.md',
              description: 'Phase 1 notes',
              created_at: '2026-01-14T00:00:00Z',
              updated_at: '',
            }),
          ],
          todos: [],
          learnings: [],
          learnings_total: 0,
          timeline: [],
        };
      }
      return {
        workstream: wsFull,
        refs_total: 2,
        refs_preview: [
          makeRefMeta({
            id: 'r-arch',
            name: 'core-architecture-design.md',
            description: 'Master architecture doc',
            updated_at: '2026-01-15T12:00:00Z',
          }),
          makeRefMeta({
            id: 'r-phase4',
            name: 'phase4-design.md',
            description: 'Phase 4 detailed spec',
            updated_at: '2026-01-17T06:00:00Z',
          }),
        ],
        todos: [
          makeTodo({ id: 't-prog', title: 'Active Task', status: 'in_progress' }),
          makeTodo({ id: 't-done', title: 'Done Task', status: 'done' }),
        ],
        learnings: [
          makeLearning({
            id: 'l-1',
            timestamp: '2026-01-16T10:00:00Z',
            summary: 'Always check binary previews',
            details: 'Use tabular decoder for Parquet.',
            why_reusable: 'Prevents UI corruption.',
            related_files: ['crates/data/src/lib.rs'],
            suggested_targets: ['alpha.testing'],
          }),
          makeLearning({
            id: 'l-2',
            timestamp: '2026-01-14T10:00:00Z',
            summary: '',
            external_dl_id: 'DL-FALLBACK-1',
            details: '',
            why_reusable: '',
            related_files: [],
            suggested_targets: [],
          }),
        ],
        learnings_total: 2,
        timeline: [
          makeTimelineEvent({
            id: 'ev-new',
            kind: 'milestone',
            timestamp: '2026-01-18T09:00:00Z',
            summary: 'Latest Milestone',
            details: 'Expanded milestone details.',
            commit_sha: 'abcdef1234',
            files: ['web-ui/src/App.tsx'],
          }),
          makeTimelineEvent({
            id: 'ev-old',
            kind: '',
            timestamp: '2026-01-13T09:00:00Z',
            summary: 'Initial Commit Milestone',
            details: '',
            commit_sha: '',
            files: [],
          }),
        ],
      };
    });
    vi.spyOn(api, 'listWorkstreamRefs').mockResolvedValue({
      refs: [makeRefMeta({ id: 'r-arch', name: 'core-architecture-design.md' })],
      total: 1,
    });
    const getRefSpy = vi.spyOn(api, 'getWorkstreamRef').mockResolvedValue({
      ref: makeRef({ id: 'r-arch', name: 'core-architecture-design.md', content_md: 'Arch Content' }),
    });

    render(<WorkstreamsView refreshTick={0} onOpenMemory={onOpenMemory} />);

    await waitFor(() => {
      expect(screen.getByText('Alpha Platform Architecture')).toBeInTheDocument();
    });

    // Goal card shows at most 3 linked memory pills + overflow dropdown for remaining linked memories
    fireEvent.click(screen.getByRole('button', { name: 'Alpha Platform Architecture' }));
    expect(onOpenMemory).toHaveBeenCalledWith('alpha.architecture');
    expect(screen.queryByRole('button', { name: 'Alpha Latency Benchmarks' })).not.toBeInTheDocument();
    const moreMemSelect = screen.getByLabelText('More linked memories');
    expect(moreMemSelect).toHaveDisplayValue('+1 more…');
    fireEvent.change(moreMemSelect, { target: { value: 'alpha.perf' } });
    expect(onOpenMemory).toHaveBeenCalledWith('alpha.perf');

    // Done / Doing / Next slots + in_progress todo + blockers + open questions
    expect(screen.getByText('Adopted embedded SQL engine')).toBeInTheDocument();
    expect(screen.getByText('Waiting on token')).toBeInTheDocument();
    expect(screen.getByText('Launch Phase 5')).toBeInTheDocument();
    expect(screen.getByText('Default sort order?')).toBeInTheDocument();
    expect(screen.getByText('In progress: Active Task')).toBeInTheDocument();

    // Expand and collapse Full Living State Doc (also shows touched files)
    fireEvent.click(screen.getByRole('button', { name: /Read Full State Doc/i }));
    expect(screen.getByText('Full Living State Document')).toBeInTheDocument();
    expect(screen.getByText('src/a.ts')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Collapse' }));
    expect(screen.queryByText('Full Living State Document')).not.toBeInTheDocument();

    // Iteration Timeline: default Latest First -> commit badge + expand/collapse details
    expect(screen.getByText('abcdef1')).toBeInTheDocument();
    expect(screen.getByText('DL-FALLBACK-1')).toBeInTheDocument();

    // Toggle sort: Latest First -> Oldest -> Latest -> Latest First
    const sortBtn = screen.getByRole('button', { name: /Latest First/i });
    fireEvent.click(sortBtn);
    expect(screen.getByRole('button', { name: /Oldest → Latest/i })).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: /Oldest → Latest/i }));
    expect(screen.getByRole('button', { name: /Latest First/i })).toBeInTheDocument();

    // Expand milestone details + learning details (with whyReusable, files, suggested target)
    const detailBtns = screen.getAllByRole('button', { name: /Details/i });
    fireEvent.click(detailBtns[0]);
    expect(screen.getByText('Expanded milestone details.')).toBeInTheDocument();
    expect(screen.getByText('web-ui/src/App.tsx')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: /Hide/i }));
    expect(screen.queryByText('Expanded milestone details.')).not.toBeInTheDocument();

    // Filter to Learnings, expand learning, click target memory
    fireEvent.click(screen.getByRole('button', { name: 'Learnings' }));
    expect(screen.getByText('Always check binary previews')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: /Details/i }));
    expect(screen.getByText('Prevents UI corruption.')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'alpha.testing' }));
    expect(onOpenMemory).toHaveBeenCalledWith('alpha.testing');

    // Filter to Milestones, then Docs -> Read Document
    fireEvent.click(screen.getByRole('button', { name: 'Milestones' }));
    expect(screen.getByText('Latest Milestone')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Docs' }));
    fireEvent.click(screen.getAllByRole('button', { name: /Read Document →/i })[0]);
    await waitFor(() => {
      expect(getRefSpy).toHaveBeenCalled();
      expect(screen.getByText('Arch Content')).toBeInTheDocument();
    });

    // Switch back to Overview & Timeline, click Key Docs button inside Goal
    fireEvent.click(screen.getByRole('button', { name: /Overview & Timeline/i }));
    fireEvent.click(screen.getByRole('button', { name: /core-architecture-design\.md/i }));
    await waitFor(() => {
      expect(screen.getByText('Arch Content')).toBeInTheDocument();
    });

    // Switch to empty-ws to test empty fallbacks & pickGoalRefs non-top-level fallback & empty filter
    fireEvent.click(screen.getByText('Empty WS').closest('button')!);
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Empty WS' })).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: /Overview & Timeline/i }));
    expect(screen.getByText('No completed decisions recorded yet.')).toBeInTheDocument();
    expect(screen.getByText('No next steps recorded yet.')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Milestones' }));
    expect(screen.getByText('No iteration events match this filter yet.')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'All' }));
    expect(screen.getAllByText('phase1-notes.md').length).toBeGreaterThanOrEqual(1);
  });

  it('edits overview fields and markdown state via Edit Doc, supports cancel, and saves with expected_revision', async () => {
    const initialWs = makeWorkstream({
      slug: 'alpha',
      revision: 'rev-7',
      decisions: ['Dec 1'],
      next_steps: ['Step 1'],
      blockers: ['Block 1'],
      open_questions: ['Q 1'],
    });
    const updatedWs = makeWorkstream({
      slug: 'alpha',
      revision: 'rev-8',
      goal: 'Updated Goal',
      current_state: '# Status\nUpdated State Body',
      decisions: ['Dec A', 'Dec B'],
      next_steps: ['Step A'],
      blockers: ['Block A'],
      open_questions: ['Q A'],
    });

    vi.spyOn(api, 'listWorkstreams').mockResolvedValue({
      workstreams: [makeSummary({ slug: 'alpha' })],
    });
    const detailSpy = vi
      .spyOn(api, 'getWorkstreamDetail')
      .mockResolvedValueOnce({
        workstream: initialWs,
        refs_total: 0,
        refs_preview: [],
        todos: [],
        learnings: [],
        learnings_total: 0,
        timeline: [],
      })
      .mockResolvedValueOnce({
        workstream: updatedWs,
        refs_total: 0,
        refs_preview: [],
        todos: [],
        learnings: [],
        learnings_total: 0,
        timeline: [],
      });
    const manageSpy = vi.spyOn(api, 'manageWorkstream').mockResolvedValue({
      workstream: updatedWs,
    });

    render(<WorkstreamsView refreshTick={0} onOpenMemory={vi.fn()} />);

    await waitFor(() => {
      expect(screen.getByRole('button', { name: /Edit Doc/i })).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: /Edit Doc/i }));
    expect(screen.getByPlaceholderText('Workstream goal')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    expect(screen.queryByPlaceholderText('Workstream goal')).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: /Edit Doc/i }));
    fireEvent.change(screen.getByPlaceholderText('Workstream goal'), {
      target: { value: 'Updated Goal' },
    });

    const textareas = screen.getAllByRole('textbox');
    // Order: sidebar search (0), goal input (1), decisions (2), nextSteps (3), blockers (4), openQuestions (5), state (6)
    fireEvent.change(textareas[2], { target: { value: '  Dec A  \n\n Dec B ' } });
    fireEvent.change(textareas[3], { target: { value: 'Step A\n   ' } });
    fireEvent.change(textareas[4], { target: { value: 'Block A' } });
    fireEvent.change(textareas[5], { target: { value: 'Q A' } });
    fireEvent.change(textareas[6], { target: { value: '# Status\nUpdated State Body' } });

    fireEvent.click(screen.getByRole('button', { name: /Save/i }));

    await waitFor(() => {
      expect(manageSpy).toHaveBeenCalledWith({
        action: 'update',
        slug: 'alpha',
        goal: 'Updated Goal',
        current_state: '# Status\nUpdated State Body',
        decisions: ['Dec A', 'Dec B'],
        blockers: ['Block A'],
        next_steps: ['Step A'],
        open_questions: ['Q A'],
        expected_revision: 'rev-7',
      });
    });
    await waitFor(() => {
      expect(detailSpy).toHaveBeenCalledTimes(2);
      expect(screen.getByText('Updated State Body')).toBeInTheDocument();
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

    render(<WorkstreamsView refreshTick={0} onOpenMemory={vi.fn()} />);

    await waitFor(() => {
      expect(screen.getByText('No todos linked yet.')).toBeInTheDocument();
    });

    const todoInput = screen.getByPlaceholderText('Add todo for this workstream…');

    fireEvent.click(screen.getByRole('button', { name: 'Add' }));
    expect(manageTodoSpy).not.toHaveBeenCalled();

    fireEvent.change(todoInput, { target: { value: 'Enter Todo' } });
    fireEvent.keyDown(todoInput, { key: 'Escape' });
    fireEvent.keyDown(todoInput, { key: 'Enter' });
    // Pressing Enter MUST NOT auto-submit (prevents accidental IME/composition submits)
    expect(manageTodoSpy).not.toHaveBeenCalled();

    fireEvent.click(screen.getByRole('button', { name: 'Add' }));
    await waitFor(() => {
      expect(manageTodoSpy).toHaveBeenCalledWith({
        action: 'create',
        title: 'Enter Todo',
        workstream_id: 'ws-alpha',
        status: 'next',
        source: 'user',
      });
    });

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

    fireEvent.change(todoInput, { target: { value: 'Button Todo' } });
    fireEvent.click(screen.getByRole('button', { name: 'Add' }));
    await waitFor(() => {
      expect(manageTodoSpy).toHaveBeenCalledWith({
        action: 'create',
        title: 'Button Todo',
        workstream_id: 'ws-alpha',
        status: 'next',
        source: 'user',
      });
    });

    // Attach + deduplicate + paste + remove + submit image Todo inside WorkstreamsView
    const wsAtt1 = {
      blob_file: 'c'.repeat(64) + '.png',
      filename: 'ws-shot.png',
      mime_type: 'image/png',
      byte_size: 400,
    };
    const wsAtt2 = {
      blob_file: 'd'.repeat(64) + '.png',
      filename: 'ws-paste.png',
      mime_type: 'image/png',
      byte_size: 300,
    };
    vi.spyOn(api, 'uploadTodoImage')
      .mockResolvedValueOnce({ attachment: wsAtt1 })
      .mockResolvedValueOnce({ attachment: wsAtt1 })
      .mockResolvedValueOnce({ attachment: wsAtt2 });

    const wsImgInput = screen.getByLabelText('Upload workstream todo image');
    const wf1 = new File([new Uint8Array([9, 9])], 'ws-shot.png', { type: 'image/png' });
    fireEvent.change(wsImgInput, { target: { files: [wf1] } });
    await waitFor(() => {
      expect(screen.getByText('ws-shot.png')).toBeInTheDocument();
    });
    fireEvent.change(wsImgInput, { target: { files: [wf1] } });
    const wf2 = new File([new Uint8Array([8, 8])], 'ws-paste.png', { type: 'image/png' });
    fireEvent.paste(todoInput, {
      clipboardData: { items: [{ type: 'image/png', getAsFile: () => wf2 }] },
    });
    await waitFor(() => {
      expect(screen.getByText('ws-paste.png')).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: 'Remove ws-shot.png' }));

    manageTodoSpy.mockClear();
    fireEvent.click(screen.getByRole('button', { name: 'Add' }));
    await waitFor(() => {
      expect(manageTodoSpy).toHaveBeenCalledWith({
        action: 'create',
        title: 'ws-paste.png',
        workstream_id: 'ws-alpha',
        status: 'next',
        source: 'user',
        attachments: [wsAtt2],
      });
    });

    const pendingToggle = screen.getByText('Pending Todo').parentElement!.previousElementSibling as HTMLButtonElement;
    fireEvent.click(pendingToggle);
    await waitFor(() => {
      expect(manageTodoSpy).toHaveBeenCalledWith({
        action: 'update',
        id: 't1',
        status: 'done',
      });
    });

    const doneToggle = screen.getByText('Completed Todo').parentElement!.previousElementSibling as HTMLButtonElement;
    fireEvent.click(doneToggle);
    await waitFor(() => {
      expect(manageTodoSpy).toHaveBeenCalledWith({
        action: 'update',
        id: 't2',
        status: 'next',
      });
    });

    // Inline Edit Todo (including undefined attachments fallback, empty-title guard, Cancel, image upload/paste/dedup/remove, Save) + Delete Todo
    fireEvent.click(screen.getByRole('button', { name: 'Edit todo Completed Todo' }));
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));

    fireEvent.click(screen.getByRole('button', { name: 'Edit todo Pending Todo' }));
    const editTitleInp = screen.getByLabelText('Edit todo title');
    fireEvent.change(editTitleInp, { target: { value: '   ' } });
    manageTodoSpy.mockClear();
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
      });
    });
    expect(detailSpy.mock.calls.length).toBeGreaterThanOrEqual(6);
  });

  it('explores references tab with search, pagination, reader viewer, and frontmatter chip variants', async () => {
    const ws = makeWorkstream({ slug: 'alpha' });
    const refMetas = [
      makeRefMeta({ id: 'r-fm', name: 'with-fm.md' }),
      makeRefMeta({ id: 'r-undef', name: 'no-meta.md' }),
      makeRefMeta({ id: 'r-str-meta', name: 'str-meta.md' }),
      makeRefMeta({ id: 'r-no-key', name: 'empty-meta.md' }),
      makeRefMeta({ id: 'r-null-fm', name: 'null-fm.md' }),
      makeRefMeta({ id: 'r-str-fm', name: 'str-fm.md' }),
    ];

    vi.spyOn(api, 'listWorkstreams').mockResolvedValue({
      workstreams: [makeSummary({ slug: 'alpha' })],
    });
    vi.spyOn(api, 'getWorkstreamDetail').mockResolvedValue({
      workstream: ws,
      refs_total: 85,
      refs_preview: refMetas,
      todos: [],
      learnings: [],
      learnings_total: 0,
      timeline: [],
    });
    const listRefsSpy = vi.spyOn(api, 'listWorkstreamRefs').mockResolvedValue({
      refs: refMetas,
      total: 85,
    });
    const refResponses: Record<string, WorkstreamRef> = {
      'r-fm': makeRef({
        id: 'r-fm',
        name: 'with-fm.md',
        description: 'Has frontmatter',
        content_md: 'FM content body',
        metadata: {
          frontmatter: {
            description: 'Filtered out',
            owner: 'ops-team',
            tier: 'core',
          },
        },
      }),
      'r-undef': makeRef({
        id: 'r-undef',
        name: 'no-meta.md',
        content_md: 'No metadata body',
        metadata: undefined,
      }),
      'r-str-meta': makeRef({
        id: 'r-str-meta',
        name: 'str-meta.md',
        content_md: 'String metadata body',
        metadata: 'not-an-object' as unknown as Record<string, unknown>,
      }),
      'r-no-key': makeRef({
        id: 'r-no-key',
        name: 'empty-meta.md',
        content_md: 'Empty metadata body',
        metadata: {},
      }),
      'r-null-fm': makeRef({
        id: 'r-null-fm',
        name: 'null-fm.md',
        content_md: 'Null frontmatter body',
        metadata: { frontmatter: null },
      }),
      'r-str-fm': makeRef({
        id: 'r-str-fm',
        name: 'str-fm.md',
        content_md: 'String frontmatter body',
        metadata: { frontmatter: 'not-object' },
      }),
    };
    const getRefSpy = vi
      .spyOn(api, 'getWorkstreamRef')
      .mockImplementation(async (_slug, refId) => ({ ref: refResponses[refId] }));

    render(<WorkstreamsView refreshTick={0} onOpenMemory={vi.fn()} />);

    await waitFor(() => {
      expect(screen.getByRole('button', { name: /References \(85\)/i })).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: /References \(85\)/i }));

    await waitFor(() => {
      expect(listRefsSpy).toHaveBeenCalledWith('alpha', '', 40, 0);
    });
    expect(
      screen.getByText(/Select a reference document on the left/i)
    ).toBeInTheDocument();

    const prevBtn = screen.getByRole('button', { name: 'Prev' });
    const nextBtn = screen.getByRole('button', { name: 'Next' });
    expect(prevBtn).toBeDisabled();
    expect(nextBtn).not.toBeDisabled();

    fireEvent.click(nextBtn);
    await waitFor(() => {
      expect(listRefsSpy).toHaveBeenCalledWith('alpha', '', 40, 40);
    });
    expect(prevBtn).not.toBeDisabled();

    fireEvent.click(prevBtn);
    await waitFor(() => {
      expect(listRefsSpy).toHaveBeenCalledWith('alpha', '', 40, 0);
    });

    fireEvent.click(nextBtn);
    await waitFor(() => {
      expect(listRefsSpy).toHaveBeenCalledWith('alpha', '', 40, 40);
    });
    fireEvent.change(screen.getByPlaceholderText('Search 85 reference docs…'), {
      target: { value: 'design' },
    });
    await waitFor(() => {
      expect(listRefsSpy).toHaveBeenCalledWith('alpha', 'design', 40, 0);
    });

    fireEvent.click(screen.getByText('with-fm.md').closest('button')!);
    await waitFor(() => {
      expect(screen.getByText('FM content body')).toBeInTheDocument();
    });
    expect(screen.getByText('owner: ops-team')).toBeInTheDocument();
    expect(screen.getByText('tier: core')).toBeInTheDocument();
    expect(screen.queryByText(/Filtered out/)).not.toBeInTheDocument();

    for (const [label, body] of [
      ['no-meta.md', 'No metadata body'],
      ['str-meta.md', 'String metadata body'],
      ['empty-meta.md', 'Empty metadata body'],
      ['null-fm.md', 'Null frontmatter body'],
      ['str-fm.md', 'String frontmatter body'],
    ]) {
      fireEvent.click(screen.getByText(label).closest('button')!);
      await waitFor(() => {
        expect(screen.getByText(body)).toBeInTheDocument();
      });
    }
    expect(getRefSpy).toHaveBeenCalledTimes(6);
  });

  it('integrates Spatial Board tab: saves layout, opens memory, opens ref into Refs tab, and switches back to Overview & Timeline', async () => {
    const onOpenMemory = vi.fn();
    const ws = makeWorkstream({
      slug: 'alpha',
      canvas_layout: {
        cards: [
          {
            id: 'c-mem',
            kind: 'memory',
            x: 20,
            y: 20,
            w: 280,
            h: 140,
            title: 'Canvas Memory',
            entity_key: 'mem.canvas.key',
            color: 'emerald',
          },
          {
            id: 'c-ref',
            kind: 'ref',
            x: 340,
            y: 20,
            w: 280,
            h: 140,
            title: 'Canvas Ref',
            entity_key: 'ref-canvas',
            color: 'paper',
          },
        ],
        edges: [],
        viewport: { x: 0, y: 0, zoom: 1 },
      },
    });

    vi.spyOn(api, 'listWorkstreams').mockResolvedValue({
      workstreams: [makeSummary({ slug: 'alpha' })],
    });
    vi.spyOn(api, 'getWorkstreamDetail').mockResolvedValue({
      workstream: ws,
      refs_total: 1,
      refs_preview: [makeRefMeta({ id: 'ref-canvas', name: 'canvas-doc.md' })],
      todos: [],
      learnings: [],
      learnings_total: 0,
      timeline: [],
    });
    const manageSpy = vi.spyOn(api, 'manageWorkstream').mockResolvedValue({ workstream: ws });
    vi.spyOn(api, 'listWorkstreamRefs').mockResolvedValue({
      refs: [makeRefMeta({ id: 'ref-canvas', name: 'canvas-doc.md' })],
      total: 1,
    });
    const getRefSpy = vi.spyOn(api, 'getWorkstreamRef').mockResolvedValue({
      ref: makeRef({
        id: 'ref-canvas',
        name: 'canvas-doc.md',
        content_md: 'Opened from Spatial Board!',
      }),
    });

    render(
      <WorkstreamsView
        initialSlug="alpha"
        initialMode="canvas"
        refreshTick={0}
        onOpenMemory={onOpenMemory}
      />
    );

    await waitFor(() => {
      expect(screen.getByText('Canvas Memory')).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: 'Save Canvas' }));
    await waitFor(() => {
      expect(manageSpy).toHaveBeenCalledWith({
        action: 'update',
        slug: 'alpha',
        canvas_layout: ws.canvas_layout,
        expected_revision: ws.revision,
      });
    });

    fireEvent.click(screen.getByRole('button', { name: /Inspect Memory/i }));
    expect(onOpenMemory).toHaveBeenCalledWith('mem.canvas.key');

    fireEvent.click(screen.getByRole('button', { name: /Read Document/i }));
    await waitFor(() => {
      expect(getRefSpy).toHaveBeenCalledWith('alpha', 'ref-canvas');
      expect(screen.getByText('Opened from Spatial Board!')).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: /Spatial Board/i }));
    await waitFor(() => {
      expect(screen.getByText('Canvas Memory')).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: /Overview & Timeline/i }));
    await waitFor(() => {
      expect(screen.getByText(/Iteration Timeline/i)).toBeInTheDocument();
    });
  });

  it('creates new workstreams via modal (validates blank slug, explicit title vs slug fallback, cancel/backdrop/stopPropagation)', async () => {
    const initialList = [makeSummary({ slug: 'alpha', title: 'Alpha Stream' })];
    const listSpy = vi
      .spyOn(api, 'listWorkstreams')
      .mockResolvedValueOnce({ workstreams: initialList })
      .mockResolvedValueOnce({
        workstreams: [
          ...initialList,
          makeSummary({ id: 'ws-new', slug: 'new-ws', title: 'New Title' }),
        ],
      })
      .mockResolvedValue({
        workstreams: [
          ...initialList,
          makeSummary({ id: 'ws-new', slug: 'new-ws', title: 'New Title' }),
          makeSummary({ id: 'ws-slug', slug: 'slug-only', title: 'slug-only' }),
        ],
      });

    vi.spyOn(api, 'getWorkstreamDetail').mockImplementation(async (slug) => ({
      workstream: makeWorkstream({ id: `id-${slug}`, slug, title: slug }),
      refs_total: 0,
      refs_preview: [],
      todos: [],
      learnings: [],
      learnings_total: 0,
      timeline: [],
    }));
    const manageSpy = vi.spyOn(api, 'manageWorkstream').mockResolvedValue({
      workstream: makeWorkstream({ slug: 'new-ws' }),
    });

    render(<WorkstreamsView refreshTick={0} onOpenMemory={vi.fn()} />);

    await waitFor(() => {
      expect(listSpy).toHaveBeenCalledTimes(1);
    });

    fireEvent.click(screen.getByRole('button', { name: /New/i }));
    expect(screen.getByText('Create New Workstream')).toBeInTheDocument();
    fireEvent.click(screen.getByText('Create New Workstream'));
    expect(screen.getByText('Create New Workstream')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    expect(screen.queryByText('Create New Workstream')).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: /New/i }));
    const backdrop = screen.getByText('Create New Workstream').closest('.fixed')!;
    fireEvent.click(backdrop);
    expect(screen.queryByText('Create New Workstream')).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: /New/i }));
    fireEvent.click(screen.getByRole('button', { name: 'Create' }));
    expect(manageSpy).not.toHaveBeenCalled();

    fireEvent.change(screen.getByPlaceholderText(/Slug/i), { target: { value: ' new-ws ' } });
    fireEvent.change(screen.getByPlaceholderText('Display title'), {
      target: { value: ' New Title ' },
    });
    fireEvent.change(screen.getByPlaceholderText('Primary goal…'), {
      target: { value: ' Ship v1 ' },
    });
    fireEvent.click(screen.getByRole('button', { name: 'Create' }));

    await waitFor(() => {
      expect(manageSpy).toHaveBeenCalledWith({
        action: 'create',
        slug: 'new-ws',
        title: 'New Title',
        goal: 'Ship v1',
        current_state: '# New Title\n\nShip v1',
      });
    });
    expect(screen.queryByText('Create New Workstream')).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: /^New$/i }));
    fireEvent.change(screen.getByPlaceholderText(/Slug/i), { target: { value: 'slug-only' } });
    fireEvent.change(screen.getByPlaceholderText('Primary goal…'), {
      target: { value: 'Fallback goal' },
    });
    fireEvent.click(screen.getByRole('button', { name: 'Create' }));

    await waitFor(() => {
      expect(manageSpy).toHaveBeenCalledWith({
        action: 'create',
        slug: 'slug-only',
        title: 'slug-only',
        goal: 'Fallback goal',
        current_state: '# slug-only\n\nFallback goal',
      });
    });
  });

  it('preserves open Reference doc, search query, expanded panels, and unsaved Edit Doc drafts across background SSE refreshTick updates (and resets only on workstream switch)', async () => {
    const refA = makeRefMeta({ id: 'ref-a', name: 'retrieval-audit.md', description: 'Audit doc' });
    const refLive = makeRefMeta({ id: 'ref-live', name: 'live-sse-added.md', description: 'Added via SSE' });

    vi.spyOn(api, 'listWorkstreams').mockResolvedValue({
      workstreams: [
        makeSummary({ id: 'ws-a', slug: 'alpha', title: 'Alpha Stream', refs_count: 1 }),
        makeSummary({ id: 'ws-b', slug: 'beta', title: 'Beta Stream', refs_count: 0 }),
      ],
    });
    const detailSpy = vi.spyOn(api, 'getWorkstreamDetail').mockImplementation(async (slug) => ({
      workstream: makeWorkstream({
        id: `ws-${slug}`,
        slug,
        title: slug === 'alpha' ? 'Alpha Stream' : 'Beta Stream',
        goal: `Goal for ${slug}`,
        current_state: `# State\nBody for ${slug}`,
      }),
      refs_total: slug === 'alpha' ? 1 : 0,
      refs_preview: slug === 'alpha' ? [refA] : [],
      todos:
        slug === 'alpha'
          ? [makeTodo({ id: 't-sse-edit', title: 'SSE Editable Todo', status: 'next' })]
          : [makeTodo({ id: 't-beta', title: 'Beta Todo', status: 'next' })],
      learnings: [],
      learnings_total: 0,
      timeline:
        slug === 'alpha'
          ? [
              makeTimelineEvent({
                id: 'tl-sse',
                summary: 'Milestone A',
                details: 'Expanded detail preserved across SSE',
              }),
            ]
          : [],
    }));
    const listRefsSpy = vi
      .spyOn(api, 'listWorkstreamRefs')
      .mockResolvedValueOnce({ refs: [refA], total: 1 })
      .mockResolvedValueOnce({ refs: [refA], total: 1 })
      .mockResolvedValue({ refs: [refLive, refA], total: 2 });
    vi.spyOn(api, 'getWorkstreamRef').mockResolvedValue({
      ref: {
        ...refA,
        content_md: 'Preserved Markdown Content After SSE Refresh',
      },
    });

    const { rerender } = render(<WorkstreamsView refreshTick={0} onOpenMemory={vi.fn()} />);

    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Alpha Stream' })).toBeInTheDocument();
    });

    // 1. Expand Full State Doc, switch Todo sort to Priority, and expand Timeline item, then trigger SSE refreshTick -> MUST all survive
    fireEvent.click(screen.getByRole('button', { name: /Read Full State Doc/i }));
    expect(screen.getByRole('button', { name: /Hide Full State Doc/i })).toBeInTheDocument();
    const sseSortGroup = screen.getByRole('group', { name: 'Sort workstream todos' });
    fireEvent.click(Array.from(sseSortGroup.querySelectorAll('button')).find((b) => b.textContent === 'Priority')!);
    fireEvent.click(screen.getByRole('button', { name: /Details/i }));
    expect(screen.getByText('Expanded detail preserved across SSE')).toBeInTheDocument();

    // 2. Open Edit Doc + inline Todo edit and type unsaved text, then trigger SSE refreshTick -> BOTH drafts MUST survive
    fireEvent.click(screen.getByRole('button', { name: 'Edit todo SSE Editable Todo' }));
    fireEvent.change(screen.getByLabelText('Edit todo title'), {
      target: { value: 'Unsaved Todo Draft Under SSE' },
    });
    fireEvent.click(screen.getByRole('button', { name: /Edit Doc/i }));
    const goalInput = screen.getByDisplayValue('Goal for alpha');
    fireEvent.change(goalInput, { target: { value: 'Unsaved user draft goal' } });

    rerender(<WorkstreamsView refreshTick={1} onOpenMemory={vi.fn()} />);
    await waitFor(() => {
      expect(api.getWorkstreamDetail).toHaveBeenCalledTimes(2);
    });
    expect(screen.getByDisplayValue('Unsaved user draft goal')).toBeInTheDocument();

    // Exit Edit Doc mode and verify inline Todo edit draft + Priority sort + Full State Doc + expanded Timeline ALL survived SSE!
    fireEvent.click(screen.getAllByRole('button', { name: 'Cancel' })[0]);
    expect(screen.getByLabelText('Edit todo title')).toHaveValue('Unsaved Todo Draft Under SSE');
    expect(
      Array.from(screen.getByRole('group', { name: 'Sort workstream todos' }).querySelectorAll('button')).find(
        (b) => b.textContent === 'Priority'
      )
    ).toHaveAttribute('aria-pressed', 'true');
    expect(screen.getByRole('button', { name: /Hide Full State Doc/i })).toBeInTheDocument();
    expect(screen.getByText('Expanded detail preserved across SSE')).toBeInTheDocument();

    // 3. Open References tab, type a filter, open a Reference doc -> trigger SSE refreshTick -> MUST keep doc & filter open AND refresh list!
    fireEvent.click(screen.getByRole('button', { name: /References \(1\)/i }));
    await waitFor(() => {
      expect(screen.getByText('retrieval-audit.md')).toBeInTheDocument();
    });
    const refSearch = screen.getByPlaceholderText(/Search 1 reference docs/i);
    fireEvent.change(refSearch, { target: { value: 'audit' } });
    fireEvent.click(screen.getByText('retrieval-audit.md').closest('button')!);
    await waitFor(() => {
      expect(screen.getByText('Preserved Markdown Content After SSE Refresh')).toBeInTheDocument();
    });

    rerender(<WorkstreamsView refreshTick={2} onOpenMemory={vi.fn()} />);
    await waitFor(() => {
      expect(listRefsSpy).toHaveBeenCalledTimes(3);
      expect(screen.getByText('live-sse-added.md')).toBeInTheDocument();
    });
    expect(screen.getByText('Preserved Markdown Content After SSE Refresh')).toBeInTheDocument();
    expect(screen.getByDisplayValue('audit')).toBeInTheDocument();
    expect(screen.queryByText(/Select a reference document on the left/i)).not.toBeInTheDocument();

    // 4. Contrast check: explicitly switching selected workstream MUST reset activeRef back to placeholder
    fireEvent.click(screen.getByText('Beta Stream').closest('button')!);
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Beta Stream' })).toBeInTheDocument();
    });
    expect(screen.getByText(/Select a reference document on the left/i)).toBeInTheDocument();
  });

  it('renders compact collapsible Workstream Cautions bar, unreviewed pending_corrections, 5-item cap, inline add/remove, and preserves open state & unsaved caution draft across SSE refreshTick', async () => {
    vi.spyOn(api, 'listWorkstreams').mockResolvedValue({
      workstreams: [
        makeSummary({
          id: 'ws-a',
          slug: 'alpha',
          title: 'Alpha Stream',
          cautions_count: 1,
          caution_preview: 'Never use zero-timeout default',
        }),
        makeSummary({
          id: 'ws-b',
          slug: 'beta',
          title: 'Beta Stream',
          cautions_count: 5,
        }),
        makeSummary({
          id: 'ws-c',
          slug: 'gamma',
          title: 'Gamma Empty Stream',
          cautions_count: 0,
        }),
      ],
    });

    const detailSpy = vi
      .spyOn(api, 'getWorkstreamDetail')
      // 1st call: 0 curated cautions + 1 pending correction (collapsed bar previews pendingCorrections[0])
      .mockResolvedValueOnce({
        workstream: makeWorkstream({ id: 'ws-a', slug: 'alpha', cautions: [] }),
        refs_total: 0,
        refs_preview: [],
        todos: [],
        learnings: [],
        learnings_total: 0,
        pending_corrections: [
          {
            id: 'lrn-corr-1',
            learning_type: 'correction',
            summary: 'Apply 1% retry budget limit',
            timestamp: '2026-01-21T12:00:00Z',
          },
        ],
        timeline: [],
      })
      // 2nd call (after adding caution): 1 curated caution + 1 pending correction
      .mockResolvedValueOnce({
        workstream: makeWorkstream({
          id: 'ws-a',
          slug: 'alpha',
          cautions: ['Group overnight jobs by reporting date'],
        }),
        refs_total: 0,
        refs_preview: [],
        todos: [],
        learnings: [],
        learnings_total: 0,
        pending_corrections: [
          {
            id: 'lrn-corr-1',
            learning_type: 'correction',
            summary: 'Apply 1% retry budget limit',
            timestamp: '2026-01-21T12:00:00Z',
          },
        ],
        timeline: [],
      })
      // 3rd+ calls (after removing caution, SSE refresh on alpha, beta 5/5 cap, gamma 0/0 empty)
      .mockImplementation(async (slug) => ({
        workstream: makeWorkstream({
          id: `ws-${slug}`,
          slug,
          title:
            slug === 'beta'
              ? 'Beta Stream'
              : slug === 'gamma'
                ? 'Gamma Empty Stream'
                : 'Alpha Stream',
          cautions:
            slug === 'beta'
              ? ['C1', 'C2', 'C3', 'C4', 'C5']
              : slug === 'gamma'
                ? []
                : ['Curated Caution Live'],
        }),
        refs_total: 0,
        refs_preview: [],
        todos: [],
        learnings: [],
        learnings_total: 0,
        pending_corrections: [],
        timeline: [],
      }));

    const manageSpy = vi.spyOn(api, 'manageWorkstream').mockResolvedValue({
      workstream: makeWorkstream({ slug: 'alpha' }),
    });

    const { rerender } = render(<WorkstreamsView refreshTick={0} onOpenMemory={vi.fn()} />);

    await waitFor(() => {
      expect(screen.getByText('1 caution')).toBeInTheDocument();
      expect(screen.getByText('5 caution')).toBeInTheDocument();
      expect(screen.getByText('Workstream Cautions (0/5)')).toBeInTheDocument();
    });

    // Collapsed by default: shows +1 pending dream badge & single-line preview, hides input
    const toggleBtn = screen.getByRole('button', { name: 'Toggle workstream cautions' });
    expect(toggleBtn).toHaveAttribute('aria-expanded', 'false');
    expect(screen.getByText('+1 pending dream')).toBeInTheDocument();
    expect(screen.getByText('Apply 1% retry budget limit')).toBeInTheDocument();
    expect(screen.queryByPlaceholderText('Add workstream caution (max 5)…')).not.toBeInTheDocument();

    // Expand dropdown -> shows unreviewed correction & Add Caution input
    fireEvent.click(toggleBtn);
    expect(toggleBtn).toHaveAttribute('aria-expanded', 'true');
    expect(screen.getByText('unreviewed correction')).toBeInTheDocument();

    // Empty caution guard does not call manageWorkstream
    fireEvent.click(screen.getByRole('button', { name: 'Add Caution' }));
    expect(manageSpy).not.toHaveBeenCalled();

    // Add a caution
    const cautionInput = screen.getByPlaceholderText('Add workstream caution (max 5)…');
    fireEvent.change(cautionInput, {
      target: { value: '  Group overnight jobs by reporting date  ' },
    });
    fireEvent.click(screen.getByRole('button', { name: 'Add Caution' }));

    await waitFor(() => {
      expect(manageSpy).toHaveBeenCalledWith({
        action: 'update',
        slug: 'alpha',
        add_cautions: ['Group overnight jobs by reporting date'],
      });
      expect(screen.getByText('• Group overnight jobs by reporting date')).toBeInTheDocument();
    });
    expect(screen.getByText('Workstream Cautions (1/5)')).toBeInTheDocument();

    // Collapse & re-expand to verify cautions[0] single-line preview when collapsed
    fireEvent.click(toggleBtn);
    expect(toggleBtn).toHaveAttribute('aria-expanded', 'false');
    expect(screen.getByText('Group overnight jobs by reporting date')).toBeInTheDocument();
    fireEvent.click(toggleBtn);
    expect(toggleBtn).toHaveAttribute('aria-expanded', 'true');

    // Remove the caution
    fireEvent.click(
      screen.getByRole('button', { name: 'Remove caution Group overnight jobs by reporting date' })
    );
    await waitFor(() => {
      expect(manageSpy).toHaveBeenCalledWith({
        action: 'update',
        slug: 'alpha',
        remove_cautions: ['Group overnight jobs by reporting date'],
      });
      expect(screen.getByText('• Curated Caution Live')).toBeInTheDocument();
    });

    // Type unsaved caution draft while expanded -> bump SSE refreshTick -> open state & draft MUST survive!
    fireEvent.change(screen.getByPlaceholderText('Add workstream caution (max 5)…'), {
      target: { value: 'Unsaved caution under SSE' },
    });
    rerender(<WorkstreamsView refreshTick={1} onOpenMemory={vi.fn()} />);
    await waitFor(() => {
      expect(detailSpy).toHaveBeenCalledTimes(4);
    });
    expect(screen.getByRole('button', { name: 'Toggle workstream cautions' })).toHaveAttribute(
      'aria-expanded',
      'true'
    );
    expect(screen.getByPlaceholderText('Add workstream caution (max 5)…')).toHaveValue(
      'Unsaved caution under SSE'
    );

    // Switch to Beta Stream (5 cautions) -> resets cautionsOpen to false & newCaution to '', and disables input at 5/5 cap!
    fireEvent.click(screen.getByText('Beta Stream').closest('button')!);
    await waitFor(() => {
      expect(screen.getByText('Workstream Cautions (5/5)')).toBeInTheDocument();
    });
    const betaToggle = screen.getByRole('button', { name: 'Toggle workstream cautions' });
    expect(betaToggle).toHaveAttribute('aria-expanded', 'false');
    expect(screen.getByText('C1')).toBeInTheDocument();
    fireEvent.click(betaToggle);
    const cappedInput = screen.getByPlaceholderText(
      'Max 5 cautions reached — remove or consolidate via chaosfold dream'
    );
    expect(cappedInput).toBeDisabled();
    expect(cappedInput).toHaveValue('');
    expect(screen.getByRole('button', { name: 'Add Caution' })).toBeDisabled();

    // Switch to Gamma Empty Stream (0 cautions, 0 pending corrections) -> collapsed placeholder & expanded empty-list branch
    fireEvent.click(screen.getByText('Gamma Empty Stream').closest('button')!);
    await waitFor(() => {
      expect(
        screen.getByText('No cautions pinned — click to expand & add guardrails')
      ).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: 'Toggle workstream cautions' }));
    expect(screen.getByPlaceholderText('Add workstream caution (max 5)…')).toBeEnabled();
  });

  it('renders Structured Artifacts (@ws/*), switches versions, previews table & JSON, and preserves open preview across SSE refreshTick', async () => {
    vi.spyOn(api, 'listWorkstreams').mockResolvedValue({
      workstreams: [
        makeSummary({ id: 'ws-alpha', slug: 'alpha', title: 'Alpha Stream' }),
        makeSummary({ id: 'ws-beta', slug: 'beta', title: 'Beta Stream' }),
      ],
    });
    vi.spyOn(api, 'graphOverview').mockResolvedValue({
      init_keys: [],
      domain_counts: {},
      nodes: [],
      edges: [],
    });

    vi.spyOn(api, 'getWorkstreamDetail').mockImplementation(async (slug) => ({
      workstream: makeWorkstream({
        id: `ws-${slug}`,
        slug,
        title: slug === 'beta' ? 'Beta Stream' : 'Alpha Stream',
      }),
      structured_artifacts:
        slug === 'alpha'
          ? [
              {
                asset_id: 'ast-sweep',
                uri: 'data://ws/alpha/param_sweep',
                shorthand: '@ws/param_sweep',
                name: 'param_sweep',
                title: 'Param Sweep',
                description: 'Grid sweep across cache ratios',
                kind: 'structured_dataset',
                version: 'v2',
                sql_table: 'ws_alpha__param_sweep',
                row_count: 128,
                byte_size: 8192,
                columns: ['service', 'score'],
                pk_columns: [],
                versions: [{ version: 'v1' }, { version: 'v2' }],
                derived_from: [],
                scope_id: 'scope-1',
                updated_at: '2026-01-22T04:00:00Z',
              },
              {
                asset_id: 'ast-json',
                uri: 'data://ws/alpha/frozen_cfg',
                shorthand: '@ws/frozen_cfg',
                name: 'frozen_cfg',
                title: 'Frozen Config',
                description: '',
                kind: 'structured_json',
                version: 'v1',
                sql_table: '',
                row_count: 1,
                byte_size: 1024,
                columns: ['threshold'],
                pk_columns: [],
                versions: [{ version: 'v1' }],
                derived_from: [],
                scope_id: 'scope-1',
                updated_at: '2026-01-22T04:05:00Z',
              },
            ]
          : [],
      refs_total: 0,
      refs_preview: [],
      todos: [],
      learnings: [],
      learnings_total: 0,
      pending_corrections: [],
      timeline: [],
    }));

    const previewSpy = vi
      .spyOn(api, 'previewDataArtifact')
      .mockImplementation(async (uri, ver) => {
        if (uri === 'data://ws/alpha/frozen_cfg') {
          return {
            status: 'ok',
            uri,
            version: ver ?? 'v1',
            kind: 'structured_json',
            value: { threshold: 0.85 },
          };
        }
        return {
          status: 'ok',
          uri,
          version: ver ?? 'v2',
          columns: ['service', 'score', 'note'],
          rows: [{ service: 'SVC_A', score: ver === 'v1' ? 1.4 : 2.3, note: null }],
        };
      });

    const { rerender } = render(<WorkstreamsView refreshTick={0} onOpenMemory={vi.fn()} />);

    await waitFor(() => {
      expect(screen.getByText('Structured Artifacts (2)')).toBeInTheDocument();
      expect(screen.getByText('@ws/param_sweep')).toBeInTheDocument();
      expect(screen.getByText('sql: ws_alpha__param_sweep')).toBeInTheDocument();
      expect(screen.getByText('1.0 KB')).toBeInTheDocument();
    });

    // Open table preview on @ws/param_sweep (v2)
    const previewBtns = screen.getAllByRole('button', { name: 'Preview' });
    fireEvent.click(previewBtns[0]);
    await waitFor(() => {
      expect(previewSpy).toHaveBeenCalledWith('data://ws/alpha/param_sweep', 'v2', 200);
      expect(screen.getByText('2.3')).toBeInTheDocument();
    });

    // Switch version dropdown from v2 -> v1
    fireEvent.change(screen.getByRole('combobox', { name: 'Select version for @ws/param_sweep' }), {
      target: { value: 'v1' },
    });
    await waitFor(() => {
      expect(previewSpy).toHaveBeenCalledWith('data://ws/alpha/param_sweep', 'v1', 200);
      expect(screen.getByText('1.4')).toBeInTheDocument();
    });

    // SSE background refreshTick MUST preserve open v1 preview!
    rerender(<WorkstreamsView refreshTick={1} onOpenMemory={vi.fn()} />);
    await waitFor(() => {
      expect(screen.getByText('1.4')).toBeInTheDocument();
      expect(screen.getByRole('button', { name: 'Hide Preview' })).toBeInTheDocument();
    });

    // Click Hide Preview -> closes table preview
    fireEvent.click(screen.getByRole('button', { name: 'Hide Preview' }));
    expect(screen.queryByText('1.4')).not.toBeInTheDocument();

    // Preview JSON artifact (@ws/frozen_cfg)
    fireEvent.click(screen.getAllByRole('button', { name: 'Preview' })[1]);
    await waitFor(() => {
      expect(screen.getByText(/"threshold": 0.85/)).toBeInTheDocument();
    });

    // Switching workstreams resets open artifact preview
    fireEvent.click(screen.getByText('Beta Stream').closest('button')!);
    await waitFor(() => {
      expect(screen.queryByText('Structured Artifacts (2)')).not.toBeInTheDocument();
    });
  });

  it('renders Workstream Views sub-tab, switches between multiple views, and handles empty/archived states', async () => {
    vi.spyOn(api, 'listWorkstreams').mockResolvedValue({
      workstreams: [makeSummary(), makeSummary({ id: 'ws-beta', slug: 'beta', title: 'Beta Stream' })],
    });
    vi.spyOn(api, 'graphOverview').mockResolvedValue({
      init_keys: [],
      domain_counts: {},
      nodes: [],
      edges: [],
    });
    const detailSpy = vi.spyOn(api, 'getWorkstreamDetail').mockImplementation(async (slug) => ({
      workstream: makeWorkstream({ slug }),
      active_views:
        slug === 'alpha'
          ? [
              {
                id: 'rcp_ws1',
                uri: 'view://ws/alpha/bench_board',
                shorthand: '@ws/bench_board',
                name: 'bench_board',
                title: 'Benchmark Board',
                description: '',
                mount: 'ws' as const,
                version: 1,
                verification_status: 'verified',
                health_status: 'failed',
                fingerprint: 'fp1',
                last_run_at: null,
                last_run_status: 'failed#fp1',
                input_assets: ['data://ws/alpha/sweep'],
                scope_id: 'scope-1',
                revision: 'r1',
                updated_at: '2026-01-23T00:00:00Z',
              },
              {
                id: 'rcp_ws2',
                uri: 'view://ws/alpha/ablation',
                shorthand: '@ws/ablation',
                name: 'ablation',
                title: 'Ablation View',
                description: '',
                mount: 'ws' as const,
                version: 1,
                verification_status: 'verified',
                health_status: 'passed',
                fingerprint: 'fp2',
                last_run_at: null,
                last_run_status: 'passed#fp2',
                input_assets: ['data://ws/alpha/sweep'],
                scope_id: 'scope-1',
                revision: 'r2',
                updated_at: '2026-01-23T00:00:00Z',
              },
            ]
          : [],
      refs_total: 0,
      refs_preview: [],
      todos: [],
      learnings: [],
      learnings_total: 0,
      timeline: [],
    }));
    vi.spyOn(api, 'runView').mockImplementation(async (target) => ({
      uri: target,
      title: target.endsWith('ablation') ? 'Ablation View' : 'Benchmark Board',
      description: '',
      version: 1,
      revision: 'r1',
      fingerprint: 'fp1',
      passed: target.endsWith('ablation'),
      error_failures: target.endsWith('ablation') ? 0 : 1,
      warn_failures: 0,
      input_versions: { s: 'v1' },
      generated_at: '2026-01-23T00:00:00Z',
      spec: {
        schema_v: 1,
        mount: 'ws',
        inputs: { s: 'data://ws/alpha/sweep' },
        blocks: [{ id: 'b', type: 'assertion_banner', query: 'main' }],
      },
      queries: {
        main: {
          columns: ['k'],
          rows: [],
          total_rows: 0,
          row_count: 0,
          truncated: false,
          assertions: [],
          passed: target.endsWith('ablation'),
          error_failures: target.endsWith('ablation') ? 0 : 1,
          warn_failures: 0,
        },
      },
      block_kpis: {},
    }));
    const archiveSpy = vi.spyOn(api, 'archiveBrokenView').mockResolvedValue({
      status: 'ok',
      id: 'rcp_ws1',
      uri: 'view://ws/alpha/bench_board',
      verification_status: 'archived',
    });

    render(<WorkstreamsView initialSlug="alpha" refreshTick={0} onOpenMemory={vi.fn()} />);

    await waitFor(() => {
      expect(screen.getByRole('button', { name: /Views \(2\)/ })).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: /Views \(2\)/ }));
    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Archive Broken View' })).toBeInTheDocument();
    });

    // Archive callback refreshes detail
    fireEvent.click(screen.getByRole('button', { name: 'Archive Broken View' }));
    await waitFor(() => {
      expect(archiveSpy).toHaveBeenCalledWith('view://ws/alpha/bench_board');
      expect(detailSpy).toHaveBeenCalledTimes(2);
    });

    // Switch to second view pill
    fireEvent.click(screen.getByRole('button', { name: 'Ablation View' }));
    await waitFor(() => {
      expect(screen.getByText('All Checks Green')).toBeInTheDocument();
    });

    // Switch to Beta Stream while on `views` tab -> renders empty Workstream Views hint
    fireEvent.click(screen.getByText('Beta Stream').closest('button')!);
    await waitFor(() => {
      expect(screen.getByText(/No active views bound to this workstream yet/)).toBeInTheDocument();
    });
  });

  it('filters sidebar by Active/Done/All status, supports Mark Done (with SSE-preserved open-todo prompt & entity-switch reset) and Reopen', async () => {
    const summaries: WorkstreamSummary[] = [
      makeSummary({ id: 'ws-a', slug: 'alpha', title: 'Alpha Active', status: 'active', open_todos_count: 2 }),
      makeSummary({ id: 'ws-b', slug: 'beta', title: 'Beta Clean', status: 'active', open_todos_count: 0 }),
      makeSummary({ id: 'ws-d', slug: 'retired', title: 'Retired Done', status: 'done', open_todos_count: 0 }),
    ];
    vi.spyOn(api, 'listWorkstreams').mockResolvedValue({ workstreams: summaries });
    const detailSpy = vi.spyOn(api, 'getWorkstreamDetail').mockImplementation(async (slug) => ({
      workstream: makeWorkstream({
        id: `id-${slug}`,
        slug,
        title: slug === 'retired' ? 'Retired Done' : slug === 'beta' ? 'Beta Clean' : 'Alpha Active',
        status: slug === 'retired' ? 'done' : 'active',
      }),
      refs_total: 0,
      refs_preview: [],
      todos:
        slug === 'alpha'
          ? [
              makeTodo({ id: 't-open-1', title: 'Open Task 1', status: 'next' }),
              makeTodo({ id: 't-done-1', title: 'Closed Task 1', status: 'done' }),
            ]
          : [],
      learnings: [],
      learnings_total: 0,
      timeline: [],
    }));
    const manageWsSpy = vi.spyOn(api, 'manageWorkstream').mockResolvedValue({
      workstream: makeWorkstream({ status: 'done' }),
      cancelled_todos_count: 1,
    });

    const { rerender } = render(
      <WorkstreamsView initialSlug="alpha" refreshTick={0} onOpenMemory={vi.fn()} />
    );

    await waitFor(() => {
      expect(detailSpy).toHaveBeenCalledWith('alpha');
    });

    // Default `active` filter hides unselected `done` workstreams
    expect(screen.getByText('Workstreams (2)')).toBeInTheDocument();
    expect(screen.queryByText('Retired Done')).not.toBeInTheDocument();

    // Open Mark Done prompt on `alpha` (1 open todo) and verify it survives live SSE `refreshTick`
    fireEvent.click(screen.getByRole('button', { name: 'Mark Done' }));
    expect(
      screen.getByText('1 open todo(s) unfinished in this workstream — complete, cancel, or keep them?')
    ).toBeInTheDocument();

    rerender(<WorkstreamsView initialSlug="alpha" refreshTick={1} onOpenMemory={vi.fn()} />);
    await waitFor(() => {
      expect(detailSpy).toHaveBeenCalledTimes(2);
    });
    expect(
      screen.getByText('1 open todo(s) unfinished in this workstream — complete, cancel, or keep them?')
    ).toBeInTheDocument();

    // Keep Active dismisses prompt; re-open and verify switching workstream resets `confirmMarkDone`
    fireEvent.click(screen.getByRole('button', { name: 'Keep Active' }));
    expect(
      screen.queryByText(/open todo\(s\) unfinished in this workstream/)
    ).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: 'Mark Done' }));
    expect(
      screen.getByText('1 open todo(s) unfinished in this workstream — complete, cancel, or keep them?')
    ).toBeInTheDocument();

    // Contrast-assert explicit entity switch to `beta` resets `confirmMarkDone`, and 0-open-todo `Mark Done` runs in 1 click
    fireEvent.click(screen.getByText('Beta Clean').closest('button')!);
    await waitFor(() => {
      expect(detailSpy).toHaveBeenCalledWith('beta');
      expect(screen.getByRole('heading', { name: 'Beta Clean' })).toBeInTheDocument();
      expect(
        screen.queryByText(/open todo\(s\) unfinished in this workstream/)
      ).not.toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: 'Mark Done' }));
    await waitFor(() => {
      expect(manageWsSpy).toHaveBeenCalledWith({
        action: 'update',
        slug: 'beta',
        status: 'done',
      });
    });

    // Switch back to `alpha`, enter Edit Doc mode, and test `Done Only`, `Done + Complete Todos`, and `Done + Cancel Todos`
    fireEvent.click(screen.getByText('Alpha Active').closest('button')!);
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Alpha Active' })).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: /Edit Doc/i }));
    manageWsSpy.mockClear();
    fireEvent.click(screen.getByRole('button', { name: 'Mark Done' }));
    fireEvent.click(screen.getByRole('button', { name: 'Done Only' }));
    await waitFor(() => {
      expect(manageWsSpy).toHaveBeenCalledWith({
        action: 'update',
        slug: 'alpha',
        status: 'done',
      });
    });

    manageWsSpy.mockClear();
    fireEvent.click(screen.getByRole('button', { name: 'Mark Done' }));
    fireEvent.click(screen.getByRole('button', { name: 'Done + Complete Todos' }));
    await waitFor(() => {
      expect(manageWsSpy).toHaveBeenCalledWith({
        action: 'update',
        slug: 'alpha',
        status: 'done',
        complete_open_todos: true,
      });
    });

    manageWsSpy.mockClear();
    fireEvent.click(screen.getByRole('button', { name: 'Mark Done' }));
    fireEvent.click(screen.getByRole('button', { name: 'Done + Cancel Todos' }));
    await waitFor(() => {
      expect(manageWsSpy).toHaveBeenCalledWith({
        action: 'update',
        slug: 'alpha',
        status: 'done',
        cancel_open_todos: true,
      });
    });

    // Filter by `done` -> shows `Retired Done` with `done` badge; select it, switch filter back to `active` (selected done ws stays visible!), and click `Reopen`
    const statusSelect = screen.getByLabelText('Filter workstreams by status');
    fireEvent.change(statusSelect, { target: { value: 'done' } });
    expect(screen.getByText('Workstreams (1)')).toBeInTheDocument();
    expect(screen.getByText('done')).toBeInTheDocument();

    fireEvent.click(screen.getByText('Retired Done').closest('button')!);
    await waitFor(() => {
      expect(detailSpy).toHaveBeenCalledWith('retired');
    });
    expect(screen.getAllByText('Done').length).toBeGreaterThanOrEqual(2);

    fireEvent.change(statusSelect, { target: { value: 'active' } });
    expect(screen.getByText('Workstreams (3)')).toBeInTheDocument();

    fireEvent.change(statusSelect, { target: { value: 'all' } });
    expect(screen.getByText('Workstreams (3)')).toBeInTheDocument();

    manageWsSpy.mockClear();
    fireEvent.click(screen.getByRole('button', { name: 'Reopen' }));
    await waitFor(() => {
      expect(manageWsSpy).toHaveBeenCalledWith({
        action: 'update',
        slug: 'retired',
        status: 'active',
      });
    });

    // Mobile Master-Detail back button & Reference reader back button
    vi.spyOn(api, 'listWorkstreamRefs').mockResolvedValue({
      refs: [
        {
          id: 'ref-mob-1',
          workstream_id: 'ws-3',
          name: 'mobile-spec.md',
          kind: 'markdown',
          description: 'Mobile layout spec',
          content_bytes: 128,
          created_at: '2026-01-26T00:00:00Z',
          updated_at: '2026-01-26T00:00:00Z',
        },
      ],
      total: 1,
    });
    vi.spyOn(api, 'getWorkstreamRef').mockResolvedValue({
      ref: {
        id: 'ref-mob-1',
        workstream_id: 'ws-3',
        name: 'mobile-spec.md',
        kind: 'markdown',
        description: 'Mobile layout spec',
        content_md: '# Mobile Spec',
        content_bytes: 128,
        metadata: {},
        created_at: '2026-01-26T00:00:00Z',
        updated_at: '2026-01-26T00:00:00Z',
      },
    });
    fireEvent.click(screen.getByRole('button', { name: /^References \(/ }));
    await waitFor(() => {
      expect(screen.getByText('mobile-spec.md')).toBeInTheDocument();
    });
    fireEvent.click(screen.getByText('mobile-spec.md'));
    await waitFor(() => {
      expect(screen.getByText('Mobile Spec')).toBeInTheDocument();
    });
    fireEvent.click(screen.getByLabelText('Back to reference list'));
    expect(screen.queryByText('Mobile Spec')).not.toBeInTheDocument();

    fireEvent.click(screen.getByLabelText('Back to workstreams list'));
    expect(screen.getAllByText('Retired Done')[0].closest('aside')).not.toHaveClass('hidden');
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

    // Explicit workstream switch resets todo filter
    fireEvent.click(screen.getByText('Beta Stream').closest('button')!);
    await waitFor(() => {
      expect(detailSpy).toHaveBeenCalledWith('beta');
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

    // 1. Adding a quick todo when backend returns `reopened_workstream: true` reloads sidebar list
    fireEvent.change(screen.getByPlaceholderText(/Add todo for this workstream/i), {
      target: { value: 'Reopen trigger task' },
    });
    fireEvent.click(screen.getByRole('button', { name: 'Add' }));
    await waitFor(() => {
      expect(listSpy).toHaveBeenCalledTimes(initialListCalls + 1);
    });

    // 2. Switching workstream todo tab to `done` and reopening a done todo reloads sidebar list too
    const wsTodoTabs = screen.getByRole('tablist', { name: 'Filter workstream todos by status' });
    fireEvent.click(Array.from(wsTodoTabs.querySelectorAll('button')).find((b) => b.textContent === 'done')!);
    const row = screen.getByText('Completed item').closest('.rounded-lg')!;
    fireEvent.click(row.querySelectorAll('button')[0]);
    await waitFor(() => {
      expect(manageTodoSpy).toHaveBeenLastCalledWith({
        action: 'update',
        id: 'tod_closed_1',
        status: 'next',
      });
      expect(listSpy).toHaveBeenCalledTimes(initialListCalls + 2);
    });
  });

  it('renders Master Execution DAG, collapsible sidebar sub-streams, roadmap breadcrumbs, inherited cautions, and preserves sidebar expansion under SSE', async () => {
    const masterSummary = makeSummary({
      id: 'ws_master',
      slug: 'master-dag',
      title: 'Master DAG Campaign',
      child_workstreams_count: 3,
      active_children_count: 1,
      ready_children_count: 1,
      waiting_children_count: 1,
      done_children_count: 0,
    });
    const childRun = makeSummary({
      id: 'ws_c1',
      slug: 'sub-w1',
      title: 'Sub Stream W1',
      status: 'active',
      parent_workstream_id: 'ws_master',
    });
    const childDone = makeSummary({
      id: 'ws_c2',
      slug: 'sub-w2',
      title: 'Sub Stream W2',
      status: 'completed',
      parent_workstream_id: 'ws_master',
    });
    const childPlanned = makeSummary({
      id: 'ws_c3',
      slug: 'sub-w3',
      title: 'Sub Stream W3',
      status: 'planned',
      parent_workstream_id: 'ws_master',
      depends_on: ['ws_c1', 'ws_c2'],
    });
    const standalone = makeSummary({
      id: 'ws_solo',
      slug: 'solo-ws',
      title: 'Solo Stream',
      status: 'active',
    });

    const dagPayload = {
      master_id: 'ws_master',
      master_slug: 'master-dag',
      master_title: 'Master DAG Campaign',
      waves: [['sub-w1', 'sub-w2'], ['sub-w3']],
      nodes: [
        {
          id: 'ws_c1',
          slug: 'sub-w1',
          title: 'Sub Stream W1',
          status: 'active',
          readiness: 'running' as const,
          wave: 0,
          goal: 'Execute part 1',
          depends_on: [],
          depends_on_slugs: [],
          waiting_on: [],
          waiting_on_slugs: [],
          upstream_incomplete: false,
          blockers: [],
          open_todos_count: 1,
          done_todos_count: 1,
          blocked_todos_count: 0,
          latest_milestone: 'Tests running',
          updated_at: '2026-01-29T11:00:00Z',
          revision: 'r1',
        },
        {
          id: 'ws_c2',
          slug: 'sub-w2',
          title: 'Sub Stream W2',
          status: 'completed',
          readiness: 'done' as const,
          wave: 0,
          goal: 'Execute part 2',
          depends_on: [],
          depends_on_slugs: [],
          waiting_on: [],
          waiting_on_slugs: [],
          upstream_incomplete: false,
          blockers: [],
          open_todos_count: 0,
          done_todos_count: 2,
          blocked_todos_count: 0,
          latest_milestone: 'Merged',
          updated_at: '2026-01-29T10:30:00Z',
          revision: 'r2',
        },
        {
          id: 'ws_c3',
          slug: 'sub-w3',
          title: 'Sub Stream W3',
          status: 'planned',
          readiness: 'waiting' as const,
          wave: 1,
          goal: 'Merge W1 and W2',
          depends_on: ['ws_c1', 'ws_c2'],
          depends_on_slugs: ['sub-w1', 'sub-w2'],
          waiting_on: ['ws_c1'],
          waiting_on_slugs: ['sub-w1'],
          upstream_incomplete: false,
          blockers: [],
          open_todos_count: 0,
          done_todos_count: 0,
          blocked_todos_count: 0,
          latest_milestone: '',
          updated_at: '2026-01-29T10:00:00Z',
          revision: 'r3',
        },
      ],
      edges: [
        { from_id: 'ws_c1', from_slug: 'sub-w1', to_id: 'ws_c3', to_slug: 'sub-w3', satisfied: false },
        { from_id: 'ws_c2', from_slug: 'sub-w2', to_id: 'ws_c3', to_slug: 'sub-w3', satisfied: true },
      ],
      ready_to_launch: ['sub-w1'],
      counts: { total: 3, done: 1, running: 1, ready: 1, waiting: 1 },
    };

    const masterSummary2 = makeSummary({
      id: 'ws_master_2',
      slug: 'master-2',
      title: 'Master Without Counts',
    });
    const childOfMaster2 = makeSummary({
      id: 'ws_m2_c1',
      slug: 'm2-child',
      title: 'M2 Child',
      status: 'active',
      parent_workstream_id: 'ws_master_2',
    });

    const listSpy = vi.spyOn(api, 'listWorkstreams').mockResolvedValue({
      workstreams: [
        masterSummary,
        childRun,
        childDone,
        childPlanned,
        standalone,
        masterSummary2,
        childOfMaster2,
      ],
    });
    vi.spyOn(api, 'getWorkstreamDetail').mockImplementation(async (slug) => {
      if (slug === 'master-dag') {
        return {
          workstream: makeWorkstream({
            id: 'ws_master',
            slug: 'master-dag',
            title: 'Master DAG Campaign',
            cautions: ['Never edit shared storage directly'],
          }),
          sub_workstreams_dag: dagPayload,
          refs_total: 0,
          refs_preview: [],
          todos: [],
          learnings: [],
          learnings_total: 0,
          timeline: [],
        };
      }
      if (slug === 'sub-w3') {
        return {
          workstream: makeWorkstream({
            id: 'ws_c3',
            slug: 'sub-w3',
            title: 'Sub Stream W3',
            status: 'planned',
            cautions: [],
            parent_workstream_id: 'ws_master',
            depends_on: ['ws_c1', 'ws_c2'],
          }),
          parent_workstream: {
            id: 'ws_master',
            slug: 'master-dag',
            title: 'Master DAG Campaign',
            status: 'active',
            goal: 'Master goal',
            updated_at: '2026-01-29T11:00:00Z',
          },
          inherited_cautions: ['Never edit shared storage directly'],
          upstream_dependencies: [
            {
              id: 'ws_c1',
              slug: 'sub-w1',
              title: 'Sub Stream W1',
              status: 'active',
              readiness: 'running',
              decisions: [],
              current_state_preview: '',
              updated_at: '2026-01-29T11:00:00Z',
            },
            {
              id: 'ws_c2',
              slug: 'sub-w2',
              title: 'Sub Stream W2',
              status: 'completed',
              readiness: 'done',
              decisions: [],
              current_state_preview: '',
              updated_at: '2026-01-29T10:30:00Z',
            },
          ],
          downstream_dependents: [
            {
              id: 'ws_solo',
              slug: 'solo-ws',
              title: 'Solo Stream',
              status: 'planned',
              readiness: 'waiting',
              waiting_on_slugs: ['sub-w3'],
              updated_at: '2026-01-29T10:00:00Z',
            },
          ],
          refs_total: 0,
          refs_preview: [],
          todos: [],
          learnings: [],
          learnings_total: 0,
          timeline: [],
        };
      }
      return {
        workstream: makeWorkstream({
          id: `id_${slug}`,
          slug,
          title: slug,
          cautions: [],
        }),
        inherited_cautions: slug === 'solo-ws' ? ['Orphan inherited caution'] : [],
        refs_total: 0,
        refs_preview: [],
        todos: [],
        learnings: [],
        learnings_total: 0,
        timeline: [],
      };
    });

    const { rerender } = render(
      <WorkstreamsView initialSlug="master-dag" refreshTick={0} onOpenMemory={vi.fn()} />
    );

    await waitFor(() => {
      expect(screen.getByLabelText('Workstream Execution DAG')).toBeInTheDocument();
    });
    expect(screen.getByText('Execution DAG (3)')).toBeInTheDocument();
    expect(screen.getByText('Wave 1')).toBeInTheDocument();
    expect(screen.getByText('Wave 2')).toBeInTheDocument();
    expect(screen.getByText('Wait: sub-w1')).toBeInTheDocument();

    // Tucked children in sidebar: collapsed initially, toggle expands all 3 children (active/planned/done)
    const subToggle = screen.getByRole('button', {
      name: 'Toggle sub-workstreams for Master DAG Campaign',
    });
    expect(subToggle).toHaveAttribute('aria-expanded', 'false');
    fireEvent.click(subToggle);
    expect(subToggle).toHaveAttribute('aria-expanded', 'true');

    // Hover & unhover W1 (which dims unrelated W2 & W2->W3 edge) to cover both highlighted and dimmed path branches
    const dagW1Btn = screen.getByRole('button', { name: 'Open sub-workstream Sub Stream W1' });
    fireEvent.mouseEnter(dagW1Btn);
    fireEvent.mouseLeave(dagW1Btn);

    // Live SSE refreshTick preserves sidebar sub-streams expansion
    rerender(<WorkstreamsView initialSlug="master-dag" refreshTick={1} onOpenMemory={vi.fn()} />);
    await waitFor(() => {
      expect(listSpy.mock.calls.length).toBeGreaterThanOrEqual(2);
    });
    expect(subToggle).toHaveAttribute('aria-expanded', 'true');

    // Open Full DAG tab from compact panel button
    fireEvent.click(screen.getByRole('button', { name: /Full DAG/i }));
    await waitFor(() => {
      expect(screen.getByText('Merge W1 and W2')).toBeInTheDocument();
    });
    // Also exercise the top DAG tab button directly
    fireEvent.click(screen.getByRole('button', { name: /DAG \(3\)/i }));

    // Click node W3 in DAG -> jumps to sub-w3 (Planned), shows breadcrumbs, Start action & inherited cautions
    const manageStartSpy = vi.spyOn(api, 'manageWorkstream').mockResolvedValue({
      workstream: makeWorkstream({ slug: 'sub-w3', status: 'active' }),
    });
    fireEvent.click(screen.getByRole('button', { name: 'Open sub-workstream Sub Stream W3' }));
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Sub Stream W3' })).toBeInTheDocument();
    });
    expect(screen.getByText('Planned')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Start' }));
    await waitFor(() => {
      expect(manageStartSpy).toHaveBeenCalledWith({
        action: 'update',
        slug: 'sub-w3',
        status: 'active',
      });
    });
    expect(screen.getByText('+1 inherited')).toBeInTheDocument();
    expect(screen.getByLabelText('Workstream roadmap links')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Toggle workstream cautions' }));
    expect(screen.getByText('Never edit shared storage directly')).toBeInTheDocument();
    expect(screen.getByText('inherited: master-dag')).toBeInTheDocument();

    // Click upstream & downstream & parent breadcrumb buttons
    fireEvent.click(screen.getByRole('button', { name: 'sub-w2 ✓' }));
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'sub-w2' })).toBeInTheDocument();
    });

    // Search sidebar directly for a tucked planned child -> renders `↑ master-dag` and `planned` pill
    fireEvent.change(screen.getByPlaceholderText('Filter workstreams…'), {
      target: { value: 'sub-w3' },
    });
    expect(screen.getByText('↑ master-dag')).toBeInTheDocument();
    fireEvent.change(screen.getByPlaceholderText('Filter workstreams…'), {
      target: { value: '' },
    });

    // Click sidebar child directly -> open sub-w3 -> click Unblocks -> solo-ws -> verify empty DAG tab fallback & parentless inherited caution branch
    fireEvent.click(screen.getByText('Sub Stream W3'));
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Sub Stream W3' })).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: 'solo-ws' }));
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'solo-ws' })).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: 'Toggle workstream cautions' }));
    expect(screen.getByText('Orphan inherited caution')).toBeInTheDocument();

    // Jump back to master via parent breadcrumb on sub-w3
    fireEvent.click(screen.getByText('Sub Stream W3'));
    await waitFor(() => {
      expect(screen.getByRole('button', { name: '↑ Parent: master-dag' })).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: '↑ Parent: master-dag' }));
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Master DAG Campaign' })).toBeInTheDocument();
    });
  });

  it('renders empty DAG tab fallback cleanly when opened directly on a workstream with no children', async () => {
    vi.spyOn(api, 'listWorkstreams').mockResolvedValue({
      workstreams: [makeSummary({ slug: 'solo', title: 'Solo Stream' })],
    });
    vi.spyOn(api, 'getWorkstreamDetail').mockResolvedValue({
      workstream: makeWorkstream({ slug: 'solo', title: 'Solo Stream' }),
      sub_workstreams_dag: null,
      refs_total: 0,
      refs_preview: [],
      todos: [],
      learnings: [],
      learnings_total: 0,
      timeline: [],
    });

    render(
      <WorkstreamsView
        initialSlug="solo"
        initialMode="dag"
        refreshTick={0}
        onOpenMemory={vi.fn()}
      />
    );

    await waitFor(() => {
      expect(
        screen.getByText('No sub-workstreams attached to this workstream yet.')
      ).toBeInTheDocument();
    });
  });

  it('shows compact todo summary preview, opens full Markdown modal, preserves it across SSE, and resets on workstream switch', async () => {
    const longMd =
      '# Associative Recall Spec\n\n' +
      'Detailed design notes covering activation thresholds, latency budgets, and non-intrusive context injection. '.repeat(
        3
      );
    vi.spyOn(api, 'listWorkstreams').mockResolvedValue({
      workstreams: [
        makeSummary({ slug: 'ws-alpha', title: 'Alpha Stream' }),
        makeSummary({ slug: 'ws-beta', title: 'Beta Stream' }),
      ],
    });
    const detailSpy = vi.spyOn(api, 'getWorkstreamDetail').mockImplementation(async (slug) => ({
      workstream: makeWorkstream({
        id: slug === 'ws-alpha' ? 'ws_a' : 'ws_b',
        slug,
        title: slug === 'ws-alpha' ? 'Alpha Stream' : 'Beta Stream',
      }),
      refs_total: 0,
      refs_preview: [],
      todos:
        slug === 'ws-alpha'
          ? [
              makeTodo({
                id: 'tod_md_ws',
                workstream_id: 'ws_a',
                title: 'Long Markdown Spec Todo',
                description: longMd,
              }),
            ]
          : [],
      learnings: [],
      learnings_total: 0,
      timeline: [],
    }));

    const { rerender } = render(
      <WorkstreamsView initialSlug="ws-alpha" refreshTick={0} onOpenMemory={vi.fn()} />
    );

    await waitFor(() => {
      expect(screen.getByText('Long Markdown Spec Todo')).toBeInTheDocument();
    });

    // Expand inline -> shows compact Summary preview + View Markdown Doc link
    fireEvent.click(screen.getByRole('button', { name: 'Long Markdown Spec Todo' }));
    expect(screen.getByText('Summary preview')).toBeInTheDocument();

    // Open full Markdown modal
    fireEvent.click(
      screen.getByRole('button', { name: 'View markdown document for Long Markdown Spec Todo' })
    );
    expect(
      screen.getByRole('dialog', { name: 'Todo document: Long Markdown Spec Todo' })
    ).toBeInTheDocument();
    expect(screen.getByRole('heading', { name: 'Associative Recall Spec' })).toBeInTheDocument();

    // Background SSE refreshTick MUST preserve open Markdown modal
    rerender(<WorkstreamsView initialSlug="ws-alpha" refreshTick={1} onOpenMemory={vi.fn()} />);
    await waitFor(() => {
      expect(detailSpy.mock.calls.length).toBeGreaterThanOrEqual(2);
    });
    expect(
      screen.getByRole('dialog', { name: 'Todo document: Long Markdown Spec Todo' })
    ).toBeInTheDocument();

    // Clicking Edit inside document modal flips smoothly into spacious Split editor
    fireEvent.click(screen.getByRole('button', { name: 'Edit todo from document modal' }));
    expect(
      screen.getByRole('dialog', { name: 'Edit todo: Long Markdown Spec Todo' })
    ).toBeInTheDocument();
    expect(screen.getByText('Live Preview')).toBeInTheDocument();

    // Close modal via Close button, reopen, then switch workstream -> explicit switch resets modal
    fireEvent.click(screen.getByRole('button', { name: 'Close todo document' }));
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();

    fireEvent.click(
      screen.getByRole('button', { name: 'View markdown document for Long Markdown Spec Todo' })
    );
    expect(screen.getByRole('dialog')).toBeInTheDocument();
    fireEvent.click(screen.getByText('Beta Stream'));
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Beta Stream' })).toBeInTheDocument();
    });
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
  });

  it('displays handling workstream badges, unassigned sub-stream indicator, and master claim counts on todos and modal', async () => {
    vi.spyOn(api, 'listWorkstreams').mockResolvedValue({
      workstreams: [
        makeSummary({
          id: 'ws_master',
          slug: 'master-dag',
          title: 'Master DAG Campaign',
          child_workstreams_count: 1,
        }),
        makeSummary({
          id: 'ws_sub1',
          slug: 'sub-w1',
          title: 'Sub Stream W1',
          status: 'active',
          parent_workstream_id: 'ws_master',
          parent_todo_id: 'tod_claimed',
        }),
      ],
    });
    vi.spyOn(api, 'getWorkstreamDetail').mockImplementation(async (slug) => {
      if (slug === 'master-dag') {
        return {
          workstream: makeWorkstream({
            id: 'ws_master',
            slug: 'master-dag',
            title: 'Master DAG Campaign',
          }),
          sub_workstreams_dag: {
            master_id: 'ws_master',
            master_slug: 'master-dag',
            master_title: 'Master DAG Campaign',
            waves: [['sub-w1']],
            nodes: [
              {
                id: 'ws_sub1',
                slug: 'sub-w1',
                title: 'Sub Stream W1',
                status: 'active',
                readiness: 'running' as const,
                wave: 0,
                goal: 'Execute claimed task',
                depends_on: [],
                depends_on_slugs: [],
                waiting_on: [],
                waiting_on_slugs: [],
                upstream_incomplete: false,
                parent_todo_id: 'tod_claimed',
                blockers: [],
                open_todos_count: 1,
                done_todos_count: 0,
                blocked_todos_count: 0,
                latest_milestone: 'Active',
                updated_at: '2026-01-30T09:00:00Z',
                revision: 'r1',
              },
            ],
            edges: [],
            ready_to_launch: [],
            counts: { total: 1, done: 0, running: 1, ready: 0, waiting: 0 },
          },
          refs_total: 0,
          refs_preview: [],
          todos: [
            makeTodo({
              id: 'tod_claimed',
              workstream_id: 'ws_master',
              title: 'Claimed Master Task',
              description: '## Claimed Spec\nHandled by sub-w1',
              status: 'next',
            }),
            makeTodo({
              id: 'tod_unclaimed',
              workstream_id: 'ws_master',
              title: 'Unassigned Master Task',
              status: 'next',
            }),
            makeTodo({
              id: 'tod_done',
              workstream_id: 'ws_master',
              title: 'Completed Master Task',
              status: 'done',
            }),
          ],
          learnings: [],
          learnings_total: 0,
          timeline: [],
        };
      }
      return {
        workstream: makeWorkstream({
          id: 'ws_sub1',
          slug: 'sub-w1',
          title: 'Sub Stream W1',
          parent_workstream_id: 'ws_master',
        }),
        sub_workstreams_dag: null,
        refs_total: 0,
        refs_preview: [],
        todos: [
          makeTodo({
            id: 'tod_child_open',
            workstream_id: 'ws_sub1',
            title: 'Leaf Child Todo',
            status: 'next',
          }),
        ],
        learnings: [],
        learnings_total: 0,
        timeline: [],
      };
    });

    render(<WorkstreamsView initialSlug="master-dag" refreshTick={0} onOpenMemory={vi.fn()} />);

    await waitFor(() => {
      expect(screen.getByText(/1\/3 done/)).toBeInTheDocument();
      expect(screen.getByText(/1 claimed/)).toBeInTheDocument();
      expect(screen.getByText(/1 unassigned/)).toBeInTheDocument();
    });
    expect(screen.getByText('No sub-stream')).toBeInTheDocument();

    // Open Claimed Master Task markdown modal -> click handling workstream pill inside modal -> jumps to sub-w1
    fireEvent.click(screen.getByRole('button', { name: 'Claimed Master Task' }));
    fireEvent.click(
      screen.getByRole('button', { name: 'View markdown document for Claimed Master Task' })
    );
    const dialog = screen.getByRole('dialog', { name: 'Todo document: Claimed Master Task' });
    const modalHandlerBtn = Array.from(dialog.querySelectorAll('button')).find((b) =>
      b.getAttribute('aria-label')?.includes('Open handling workstream sub-w1')
    )!;
    fireEvent.click(modalHandlerBtn);
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Sub Stream W1' })).toBeInTheDocument();
    });
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
    // Leaf workstream with no child DAG does NOT show noisy "No sub-stream" badge
    expect(screen.queryByText('No sub-stream')).not.toBeInTheDocument();

    // Return to Master -> open Edit modal on Unassigned Master Task (shows No sub-stream badge in modal) -> close -> click card handler pill
    fireEvent.click(screen.getByText('Master DAG Campaign').closest('button')!);
    await waitFor(() => {
      expect(
        screen.getByRole('button', { name: 'Open handling workstream sub-w1' })
      ).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: 'Edit todo Unassigned Master Task' }));
    const unassignedDialog = screen.getByRole('dialog', {
      name: 'Edit todo: Unassigned Master Task',
    });
    expect(unassignedDialog).toHaveTextContent('No sub-stream');
    fireEvent.click(screen.getByRole('button', { name: 'Close todo document' }));
    fireEvent.click(screen.getByRole('button', { name: 'Open handling workstream sub-w1' }));
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Sub Stream W1' })).toBeInTheDocument();
    });
  });

  it('opens dedicated Assets tab, renders linked assets with live preview, binds/unlinks assets, and deep-links to Assets & SQL', async () => {
    const ws = makeWorkstream({ id: 'ws_assets', slug: 'alpha-assets', title: 'Alpha Assets WS' });
    const linkedAsset = {
      asset: {
        id: 'ast_linked_1',
        scope_id: 'personal',
        uri: 'data://ws/alpha-assets/scores',
        title: 'Alpha Scores Parquet',
        description: 'Simulation summary scores',
        kind: 'structured_dataset',
        storage_mode: 'managed',
        source_url: '',
        mount_name: 'local',
        remote_prefix: 'scores.parquet',
        local_blob_sha256: 'abc',
        mime_type: 'application/vnd.apache.parquet',
        byte_size: 2048,
        object_count: 1,
        etag: 'e1',
        schema: null,
        descriptor: {
          granularity: 'artifact',
          catalog_status: 'described',
          virtual_path: 'Telemetry/Metrics',
          when_to_use: 'Score comparison',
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
        created_at: '2026-02-01T00:00:00Z',
        updated_at: '2026-02-01T01:00:00Z',
      },
      health: { status: 'ready' as const, detail: 'Local ready', source_device: 'local' },
      relations: ['linked' as const, 'workstream_data' as const],
      explicit: true,
      sql_table: 'ws_alpha_assets__scores',
    };

    vi.spyOn(api, 'listWorkstreams').mockResolvedValue({
      workstreams: [makeSummary({ id: ws.id, slug: ws.slug, title: ws.title })],
    });
    const detailSpy = vi.spyOn(api, 'getWorkstreamDetail').mockResolvedValue({
      workstream: ws,
      linked_assets: [linkedAsset],
      refs_total: 0,
      refs_preview: [],
      todos: [],
      learnings: [],
      learnings_total: 0,
      timeline: [],
    });
    vi.spyOn(api, 'graphOverview').mockResolvedValue({
      nodes: [],
      edges: [],
      init_keys: [],
      domain_counts: {},
    });
    vi.spyOn(api, 'fetchAssetText').mockResolvedValue({
      contentType: 'application/vnd.kernel.table+json',
      text: JSON.stringify({
        preview_kind: 'table',
        format: 'parquet',
        total_rows: 1,
        columns: ['service', 'score'],
        rows: [{ service: 'SVC-A', score: 98.5 }],
        truncated: false,
      }),
    });
    const manageSpy = vi.spyOn(api, 'manageWorkstream').mockResolvedValue({ workstream: ws });
    const onOpenAsset = vi.fn();

    render(
      <WorkstreamsView
        initialSlug="alpha-assets"
        refreshTick={0}
        onOpenMemory={vi.fn()}
        onOpenAsset={onOpenAsset}
      />
    );

    await waitFor(() => {
      expect(screen.getByRole('button', { name: /Assets \(1\)/ })).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: /Assets \(1\)/ }));
    await waitFor(() => {
      expect(screen.getByText('98.5')).toBeInTheDocument();
    });

    // Deep-link button jumps to Assets & SQL for this exact asset
    fireEvent.click(screen.getByRole('button', { name: /Open in Assets & SQL/ }));
    expect(onOpenAsset).toHaveBeenCalledWith('ast_linked_1');

    // Unlink triggers manageWorkstream + refreshes workstream detail
    fireEvent.click(screen.getByRole('button', { name: /Unlink/ }));
    await waitFor(() => {
      expect(manageSpy).toHaveBeenCalledWith({
        action: 'update',
        slug: 'alpha-assets',
        remove_assets: ['data://ws/alpha-assets/scores'],
      });
      expect(detailSpy.mock.calls.length).toBeGreaterThanOrEqual(2);
    });
  });

  it('pins and unpins top-level workstreams, disables Mark Done while pinned, and hides Pin on child workstreams', async () => {
    let pinnedState = false;
    const standingSummary = () =>
      makeSummary({
        id: 'ws_standing',
        slug: 'standing-stream',
        title: 'Standing Stream',
        status: 'active',
        pinned: pinnedState,
        updated_at: '2026-01-27T00:00:00Z',
      });
    const childSummary = makeSummary({
      id: 'ws_child_pin',
      slug: 'child-stream',
      title: 'Child Stream',
      status: 'active',
      parent_workstream_id: 'ws_standing',
      updated_at: '2026-01-28T00:00:00Z',
    });

    vi.spyOn(api, 'listWorkstreams').mockImplementation(async () => ({
      workstreams: [standingSummary(), childSummary],
    }));
    vi.spyOn(api, 'getWorkstreamDetail').mockImplementation(async (slug) => ({
      workstream:
        slug === 'child-stream'
          ? makeWorkstream({
              id: 'ws_child_pin',
              slug: 'child-stream',
              title: 'Child Stream',
              parent_workstream_id: 'ws_standing',
            })
          : makeWorkstream({
              id: 'ws_standing',
              slug: 'standing-stream',
              title: 'Standing Stream',
              pinned: pinnedState,
            }),
      refs_total: 0,
      refs_preview: [],
      todos: [],
      learnings: [],
      learnings_total: 0,
      timeline: [],
    }));
    const manageSpy = vi.spyOn(api, 'manageWorkstream').mockImplementation(async (body) => {
      if (body.action === 'pin') pinnedState = true;
      if (body.action === 'unpin') pinnedState = false;
      return {
        workstream: makeWorkstream({
          id: 'ws_standing',
          slug: 'standing-stream',
          title: 'Standing Stream',
          pinned: pinnedState,
        }),
      };
    });

    render(
      <WorkstreamsView
        initialSlug="standing-stream"
        refreshTick={0}
        onOpenMemory={vi.fn()}
      />
    );

    await waitFor(() => {
      expect(screen.getByRole('button', { name: /^Pin$/ })).toBeInTheDocument();
    });
    expect(screen.getByRole('button', { name: /Mark Done/ })).not.toBeDisabled();

    // Pin top-level stream -> shows sidebar pinned badge, switches button to Pinned, disables Mark Done
    fireEvent.click(screen.getByRole('button', { name: /^Pin$/ }));
    await waitFor(() => {
      expect(manageSpy).toHaveBeenCalledWith({ action: 'pin', slug: 'standing-stream' });
      expect(screen.getByRole('button', { name: /^Pinned$/ })).toBeInTheDocument();
    });
    expect(screen.getByText('pinned')).toBeInTheDocument();
    const disabledDone = screen.getByRole('button', { name: /Mark Done/ });
    expect(disabledDone).toBeDisabled();
    expect(disabledDone).toHaveAttribute('title', 'Unpin first to mark done');

    // Unpin top-level stream -> re-enables Mark Done
    fireEvent.click(screen.getByRole('button', { name: /^Pinned$/ }));
    await waitFor(() => {
      expect(manageSpy).toHaveBeenCalledWith({ action: 'unpin', slug: 'standing-stream' });
      expect(screen.getByRole('button', { name: /^Pin$/ })).toBeInTheDocument();
    });
    expect(screen.getByRole('button', { name: /Mark Done/ })).not.toBeDisabled();

    // Switch to child workstream -> Pin toggle is NOT shown
    fireEvent.click(screen.getByRole('button', { name: /Toggle sub-workstreams for Standing Stream/ }));
    fireEvent.click(screen.getByRole('button', { name: /Child Stream/ }));
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Child Stream' })).toBeInTheDocument();
    });
    expect(screen.queryByRole('button', { name: /^Pin$/ })).not.toBeInTheDocument();
    expect(screen.queryByRole('button', { name: /^Pinned$/ })).not.toBeInTheDocument();
  });

  it('clears active/blocked workstream blockers inline and hides Active Blockers on done workstreams', async () => {
    let activeBlockers = ['Repo-wide CI outage'];
    let blockedStatus: 'blocked' | 'active' = 'blocked';

    vi.spyOn(api, 'listWorkstreams').mockImplementation(async () => ({
      workstreams: [
        makeSummary({
          id: 'ws_blk_note',
          slug: 'blk-note',
          title: 'Blocker Note Stream',
          status: 'active',
          blockers_count: activeBlockers.length,
        }),
        makeSummary({
          id: 'ws_blk_status',
          slug: 'blk-status',
          title: 'Status Blocked Stream',
          status: blockedStatus,
          blockers_count: 0,
        }),
        makeSummary({
          id: 'ws_blk_done',
          slug: 'blk-done',
          title: 'Done With Stale Blocker',
          status: 'done',
          blockers_count: 1,
        }),
      ],
    }));
    vi.spyOn(api, 'getWorkstreamDetail').mockImplementation(async (slug) => {
      const ws =
        slug === 'blk-status'
          ? makeWorkstream({
              id: 'ws_blk_status',
              slug: 'blk-status',
              title: 'Status Blocked Stream',
              status: blockedStatus,
              blockers: [],
              revision: 'r-status',
            })
          : slug === 'blk-done'
            ? makeWorkstream({
                id: 'ws_blk_done',
                slug: 'blk-done',
                title: 'Done With Stale Blocker',
                status: 'done',
                blockers: ['Historical outage'],
                revision: 'r-done',
              })
            : makeWorkstream({
                id: 'ws_blk_note',
                slug: 'blk-note',
                title: 'Blocker Note Stream',
                status: 'active',
                blockers: activeBlockers,
                revision: 'r-note',
              });
      return {
        workstream: ws,
        refs_total: 0,
        refs_preview: [],
        todos: [],
        learnings: [],
        learnings_total: 0,
        timeline: [],
      };
    });
    const manageSpy = vi.spyOn(api, 'manageWorkstream').mockImplementation(async (body) => {
      if (body.slug === 'blk-note') activeBlockers = [];
      if (body.slug === 'blk-status') blockedStatus = 'active';
      return { workstream: makeWorkstream({ slug: String(body.slug) }) };
    });

    render(<WorkstreamsView initialSlug="blk-note" refreshTick={0} onOpenMemory={vi.fn()} />);

    // 1. Active stream with blocker note -> Clear clears blockers without status override
    await waitFor(() => {
      expect(screen.getByText('Active Blockers (1)')).toBeInTheDocument();
      expect(screen.getByText('Repo-wide CI outage')).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: 'Clear workstream blockers' }));
    await waitFor(() => {
      expect(manageSpy).toHaveBeenCalledWith({
        action: 'update',
        slug: 'blk-note',
        blockers: [],
        expected_revision: 'r-note',
      });
      expect(screen.queryByText(/Active Blockers/)).not.toBeInTheDocument();
    });

    // 2. Status=blocked stream with empty blockers[] -> shows Active Blockers (0) and Clear resumes active
    fireEvent.click(screen.getByText('Status Blocked Stream').closest('button')!);
    await waitFor(() => {
      expect(screen.getByText('Active Blockers (0)')).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: 'Clear workstream blockers' }));
    await waitFor(() => {
      expect(manageSpy).toHaveBeenCalledWith({
        action: 'update',
        slug: 'blk-status',
        blockers: [],
        status: 'active',
        expected_revision: 'r-status',
      });
      expect(screen.queryByText(/Active Blockers/)).not.toBeInTheDocument();
    });

    // 3. Done stream with historical blockers[] -> hides Active Blockers alert box
    fireEvent.change(screen.getByLabelText('Filter workstreams by status'), {
      target: { value: 'done' },
    });
    fireEvent.click(screen.getByText('Done With Stale Blocker').closest('button')!);
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Done With Stale Blocker' })).toBeInTheDocument();
    });
    expect(screen.queryByText(/Active Blockers/)).not.toBeInTheDocument();
  });

  it('preserves editor base revision across SSE updates, surfaces 409 conflicts with Reload/Overwrite, and handles archived status', async () => {
    let remoteRev = 'rev-base-1';
    let remoteState = '# Base state';
    let remoteGoal = 'Base goal';
    let remotePinned = false;

    vi.spyOn(api, 'listWorkstreams').mockResolvedValue({
      workstreams: [
        makeSummary({
          id: 'ws_conc',
          slug: 'conc-stream',
          title: 'Concurrent Stream',
          status: 'active',
          revision: remoteRev,
        }),
        makeSummary({
          id: 'ws_arch',
          slug: 'arch-stream',
          title: 'Archived Stream',
          status: 'archived',
          blockers_count: 1,
          revision: 'rev-arch',
        }),
      ],
    });
    vi.spyOn(api, 'getWorkstreamDetail').mockImplementation(async (slug) => {
      if (slug === 'arch-stream') {
        return {
          workstream: makeWorkstream({
            id: 'ws_arch',
            slug: 'arch-stream',
            title: 'Archived Stream',
            status: 'archived',
            blockers: ['Old archived blocker'],
            revision: 'rev-arch',
          }),
          refs_total: 0,
          refs_preview: [],
          todos: [],
          learnings: [],
          learnings_total: 0,
          timeline: [],
        };
      }
      return {
        workstream: makeWorkstream({
          id: 'ws_conc',
          slug: 'conc-stream',
          title: 'Concurrent Stream',
          goal: remoteGoal,
          current_state: remoteState,
          pinned: remotePinned,
          revision: remoteRev,
        }),
        refs_total: 0,
        refs_preview: [],
        todos: [],
        learnings: [],
        learnings_total: 0,
        timeline: [],
      };
    });

    const manageSpy = vi.spyOn(api, 'manageWorkstream').mockImplementation(async (body) => {
      if (body.expected_revision && body.expected_revision !== remoteRev) {
        throw new ApiError(409, 'revision mismatch');
      }
      remoteGoal = String(body.goal ?? remoteGoal);
      remoteState = String(body.current_state ?? remoteState);
      remoteRev = 'rev-saved-3';
      return { workstream: makeWorkstream({ slug: 'conc-stream', revision: remoteRev }) };
    });

    const { rerender } = render(
      <WorkstreamsView initialSlug="conc-stream" refreshTick={0} onOpenMemory={vi.fn()} />
    );

    await waitFor(() => {
      expect(screen.getByRole('button', { name: /Edit Doc/i })).toBeInTheDocument();
    });

    // 1. Open Edit Doc on rev-base-1 and edit only goal
    fireEvent.click(screen.getByRole('button', { name: /Edit Doc/i }));
    const goalInput = screen.getByPlaceholderText('Workstream goal');
    fireEvent.change(goalInput, { target: { value: 'Local edited goal' } });

    // 2. Concurrent remote mutation advances revision -> SSE refreshTick arrives
    remoteRev = 'rev-remote-2';
    remoteState = '## Status\n- Remote agent update';
    remotePinned = true;
    rerender(
      <WorkstreamsView initialSlug="conc-stream" refreshTick={1} onOpenMemory={vi.fn()} />
    );

    await waitFor(() => {
      expect(screen.getByRole('alert')).toHaveTextContent(
        /Updated remotely while you were editing/
      );
    });
    // Local draft is preserved while live pin state updated
    expect(screen.getByPlaceholderText('Workstream goal')).toHaveValue('Local edited goal');
    expect(screen.getByRole('button', { name: /^Pinned$/ })).toBeInTheDocument();

    // 3. Clicking normal Save MUST send original base revision rev-base-1 -> rejected with 409!
    fireEvent.click(screen.getByRole('button', { name: /^Save$/ }));
    await waitFor(() => {
      expect(manageSpy).toHaveBeenCalledWith(
        expect.objectContaining({
          slug: 'conc-stream',
          expected_revision: 'rev-base-1',
        })
      );
      expect(screen.getByRole('alert')).toHaveTextContent(/409 Conflict/);
    });
    expect(remoteState).toBe('## Status\n- Remote agent update');

    // 4. Explicit Reload Latest discards stale draft and loads remote state
    fireEvent.click(screen.getByRole('button', { name: 'Reload Latest' }));
    await waitFor(() => {
      expect(screen.queryByPlaceholderText('Workstream goal')).not.toBeInTheDocument();
      expect(screen.getByText('Remote agent update')).toBeInTheDocument();
    });

    // 5. Re-enter edit mode, simulate non-409 Error & non-Error save failures, then explicit Overwrite with My Draft
    fireEvent.click(screen.getByRole('button', { name: /Edit Doc/i }));
    fireEvent.change(screen.getByPlaceholderText('Workstream goal'), {
      target: { value: 'Forced overwrite goal' },
    });
    manageSpy.mockRejectedValueOnce(new Error('network blip'));
    fireEvent.click(screen.getByRole('button', { name: /^Save$/ }));
    await waitFor(() => {
      expect(screen.getByRole('alert')).toHaveTextContent('network blip');
    });
    manageSpy.mockRejectedValueOnce('raw string failure');
    fireEvent.click(screen.getByRole('button', { name: /^Save$/ }));
    await waitFor(() => {
      expect(screen.getByRole('alert')).toHaveTextContent('Failed to save workstream');
    });

    // Trigger remote update again, then explicitly click Overwrite with My Draft -> sends latest rev
    remoteRev = 'rev-remote-3';
    rerender(
      <WorkstreamsView initialSlug="conc-stream" refreshTick={2} onOpenMemory={vi.fn()} />
    );
    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Overwrite with My Draft' })).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: 'Overwrite with My Draft' }));
    await waitFor(() => {
      expect(manageSpy).toHaveBeenCalledWith(
        expect.objectContaining({
          slug: 'conc-stream',
          goal: 'Forced overwrite goal',
          expected_revision: 'rev-remote-3',
        })
      );
      expect(screen.queryByPlaceholderText('Workstream goal')).not.toBeInTheDocument();
    });

    // 6. Archived workstream shows Archived badge, Reopen button, and hides Active Blockers
    fireEvent.change(screen.getByLabelText('Filter workstreams by status'), {
      target: { value: 'done' },
    });
    fireEvent.click(screen.getByText('Archived Stream').closest('button')!);
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Archived Stream' })).toBeInTheDocument();
    });
    expect(screen.getByText('Archived')).toBeInTheDocument();
    expect(screen.getAllByText('archived').length).toBeGreaterThanOrEqual(1);
    expect(screen.getByRole('button', { name: /Reopen/ })).toBeInTheDocument();
    expect(screen.queryByText(/Active Blockers/)).not.toBeInTheDocument();
  });

  it('preserves a draft opened while an SSE detail fetch is already in flight and ignores stale out-of-order responses', async () => {
    type DetailRes = Awaited<ReturnType<typeof api.getWorkstreamDetail>>;
    let resolveInFlight!: (val: DetailRes) => void;
    let resolveStale!: (val: DetailRes) => void;
    let resolveFresh!: (val: DetailRes) => void;

    const makeDetailRes = (overrides: Partial<Workstream>): DetailRes => ({
      workstream: makeWorkstream({
        id: 'ws_inflight',
        slug: 'inflight-stream',
        title: 'InFlight Stream',
        goal: 'Initial goal',
        current_state: '## Status\n- Initial state',
        revision: 'rev-1',
        ...overrides,
      }),
      refs_total: 0,
      refs_preview: [],
      todos: [],
      learnings: [],
      learnings_total: 0,
      timeline: [],
    });

    vi.spyOn(api, 'listWorkstreams').mockResolvedValue({
      workstreams: [
        makeSummary({
          id: 'ws_inflight',
          slug: 'inflight-stream',
          title: 'InFlight Stream',
          status: 'active',
        }),
      ],
    });
    vi.spyOn(api, 'graphOverview').mockResolvedValue({
      nodes: [],
      edges: [],
      init_keys: [],
      domain_counts: {},
    });

    let detailCall = 0;
    vi.spyOn(api, 'getWorkstreamDetail').mockImplementation(() => {
      detailCall += 1;
      if (detailCall === 1) {
        return Promise.resolve(makeDetailRes({ revision: 'rev-1' }));
      }
      if (detailCall === 2) {
        return new Promise((res) => {
          resolveInFlight = res;
        });
      }
      if (detailCall === 3) {
        return new Promise((res) => {
          resolveStale = res;
        });
      }
      return new Promise((res) => {
        resolveFresh = res;
      });
    });

    const { rerender } = render(
      <WorkstreamsView initialSlug="inflight-stream" refreshTick={0} onOpenMemory={vi.fn()} />
    );

    await waitFor(() => {
      expect(screen.getByRole('button', { name: /Edit Doc/i })).toBeInTheDocument();
    });

    // 1. Background SSE fetch starts while in view mode (not editing yet)
    rerender(
      <WorkstreamsView initialSlug="inflight-stream" refreshTick={1} onOpenMemory={vi.fn()} />
    );
    await waitFor(() => {
      expect(detailCall).toBe(2);
    });

    // 2. While that SSE fetch is STILL in flight, user opens Edit Doc and types a new draft
    fireEvent.click(screen.getByRole('button', { name: /Edit Doc/i }));
    fireEvent.change(screen.getByPlaceholderText('Workstream goal'), {
      target: { value: 'Unsaved in-flight draft' },
    });

    // 3. Delayed SSE fetch resolves -> MUST NOT close editor or wipe user's draft; surfaces conflict alert
    resolveInFlight(
      makeDetailRes({
        revision: 'rev-2',
        goal: 'Remote goal update',
        current_state: '## Status\n- Remote update arrived mid-edit',
      })
    );
    await waitFor(() => {
      expect(screen.getByRole('alert')).toHaveTextContent(
        /Updated remotely while you were editing/
      );
    });
    expect(screen.getByPlaceholderText('Workstream goal')).toHaveValue('Unsaved in-flight draft');

    // 4. Out-of-order responses: older slow response resolving AFTER newer response is ignored
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    rerender(
      <WorkstreamsView initialSlug="inflight-stream" refreshTick={2} onOpenMemory={vi.fn()} />
    );
    await waitFor(() => {
      expect(detailCall).toBe(3);
    });
    rerender(
      <WorkstreamsView initialSlug="inflight-stream" refreshTick={3} onOpenMemory={vi.fn()} />
    );
    await waitFor(() => {
      expect(detailCall).toBe(4);
    });
    resolveFresh(makeDetailRes({ revision: 'rev-fresh', title: 'Fresh Stream Title' }));
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Fresh Stream Title' })).toBeInTheDocument();
    });
    resolveStale(makeDetailRes({ revision: 'rev-stale', title: 'Stale Stream Title' }));
    await Promise.resolve();
    expect(screen.getByRole('heading', { name: 'Fresh Stream Title' })).toBeInTheDocument();
    expect(screen.queryByRole('heading', { name: 'Stale Stream Title' })).not.toBeInTheDocument();
  });

  it('ignores delayed mutation callbacks and refs responses after navigating to another workstream', async () => {
    let pinA = false;
    let resolvePinA!: (val: { workstream: Workstream }) => void;
    let resolveSaveA!: (val: { workstream: Workstream }) => void;
    let rejectSaveA!: (err: unknown) => void;
    let resolveRefsA!: (val: { refs: WorkstreamRefMeta[]; total: number }) => void;

    const wsA = makeWorkstream({
      id: 'ws_a',
      slug: 'stream-a',
      title: 'Stream Alpha',
      goal: 'Alpha goal',
      revision: 'rev-a-1',
    });
    const wsB = makeWorkstream({
      id: 'ws_b',
      slug: 'stream-b',
      title: 'Stream Beta',
      goal: 'Beta goal',
      revision: 'rev-b-1',
    });

    vi.spyOn(api, 'listWorkstreams').mockImplementation(async () => ({
      workstreams: [
        makeSummary({
          id: 'ws_a',
          slug: 'stream-a',
          title: 'Stream Alpha',
          pinned: pinA,
          status: 'active',
        }),
        makeSummary({
          id: 'ws_b',
          slug: 'stream-b',
          title: 'Stream Beta',
          status: 'active',
        }),
      ],
    }));
    vi.spyOn(api, 'graphOverview').mockResolvedValue({
      nodes: [],
      edges: [],
      init_keys: [],
      domain_counts: {},
    });
    const detailSpy = vi.spyOn(api, 'getWorkstreamDetail').mockImplementation(async (slug) => ({
      workstream: slug === 'stream-a' ? { ...wsA, pinned: pinA } : wsB,
      refs_total: 1,
      refs_preview: [],
      todos: [],
      learnings: [],
      learnings_total: 0,
      timeline: [],
    }));
    vi.spyOn(api, 'listWorkstreamRefs').mockImplementation((slug) => {
      if (slug === 'stream-a') {
        return new Promise((res) => {
          resolveRefsA = res;
        });
      }
      return Promise.resolve({
        refs: [
          {
            id: 'ref_b1',
            workstream_id: 'ws_b',
            name: 'beta-spec.md',
            description: 'Beta ref',
            kind: 'reference',
            content_bytes: 120,
            created_at: '2026-02-05T00:00:00Z',
            updated_at: '2026-02-05T00:00:00Z',
          },
        ],
        total: 1,
      });
    });

    let manageCall = 0;
    vi.spyOn(api, 'manageWorkstream').mockImplementation((body) => {
      manageCall += 1;
      if (body.action === 'pin') {
        return new Promise((res) => {
          resolvePinA = res;
        });
      }
      if (manageCall === 2) {
        return new Promise((res) => {
          resolveSaveA = res;
        });
      }
      return new Promise((_, rej) => {
        rejectSaveA = rej;
      });
    });

    render(<WorkstreamsView initialSlug="stream-a" refreshTick={0} onOpenMemory={vi.fn()} />);

    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Stream Alpha' })).toBeInTheDocument();
    });

    // 1. Trigger Pin on Stream Alpha (delayed POST), then switch to Stream Beta before POST resolves
    fireEvent.click(screen.getByRole('button', { name: /^Pin$/ }));
    fireEvent.click(screen.getByText('Stream Beta').closest('button')!);
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Stream Beta' })).toBeInTheDocument();
    });
    const detailCallsBeforePinResolve = detailSpy.mock.calls.length;
    pinA = true;
    resolvePinA({ workstream: { ...wsA, pinned: true } });
    await waitFor(() => {
      expect(screen.getByText('pinned')).toBeInTheDocument();
    });
    // Must NOT have reloaded Stream Alpha's detail or replaced Stream Beta!
    expect(detailSpy.mock.calls.length).toBe(detailCallsBeforePinResolve);
    expect(screen.getByRole('heading', { name: 'Stream Beta' })).toBeInTheDocument();

    // 2. Switch back to Stream Alpha, trigger Save (delayed POST), switch to Stream Beta & open Edit Doc,
    //    then resolve Stream Alpha's Save -> Beta's editor & heading MUST survive!
    fireEvent.click(screen.getByText('Stream Alpha').closest('button')!);
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Stream Alpha' })).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: /Edit Doc/i }));
    fireEvent.click(screen.getByRole('button', { name: /^Save$/ }));

    fireEvent.click(screen.getByText('Stream Beta').closest('button')!);
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Stream Beta' })).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: /Edit Doc/i }));
    fireEvent.change(screen.getByPlaceholderText('Workstream goal'), {
      target: { value: 'Beta local draft' },
    });
    resolveSaveA({ workstream: wsA });
    await Promise.resolve();
    await Promise.resolve();
    expect(screen.getByRole('heading', { name: 'Stream Beta' })).toBeInTheDocument();
    expect(screen.getByPlaceholderText('Workstream goal')).toHaveValue('Beta local draft');

    // 3. Switch to Stream Alpha, trigger Save that rejects after switching to Stream Beta -> no alert leaks into Beta
    fireEvent.click(screen.getByText('Stream Alpha').closest('button')!);
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Stream Alpha' })).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: /Edit Doc/i }));
    fireEvent.click(screen.getByRole('button', { name: /^Save$/ }));
    fireEvent.click(screen.getByText('Stream Beta').closest('button')!);
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Stream Beta' })).toBeInTheDocument();
    });
    rejectSaveA(new ApiError(409, 'stale alpha conflict'));
    await Promise.resolve();
    await Promise.resolve();
    expect(screen.queryByRole('alert')).not.toBeInTheDocument();

    // 4. Switch to Stream Alpha, open References tab (delayed listWorkstreamRefs), switch to Stream Beta ->
    //    resolving Alpha's refs late MUST NOT overwrite Beta's refs!
    fireEvent.click(screen.getByText('Stream Alpha').closest('button')!);
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Stream Alpha' })).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: /^References\b/i }));
    await waitFor(() => {
      expect(resolveRefsA).toBeTypeOf('function');
    });
    fireEvent.click(screen.getByText('Stream Beta').closest('button')!);
    await waitFor(() => {
      expect(screen.getByText('beta-spec.md')).toBeInTheDocument();
    });
    resolveRefsA({
      refs: [
        {
          id: 'ref_a1',
          workstream_id: 'ws_a',
          name: 'alpha-stale-ref.md',
          description: 'Alpha stale ref',
          kind: 'reference',
          content_bytes: 99,
          created_at: '2026-02-05T00:00:00Z',
          updated_at: '2026-02-05T00:00:00Z',
        },
      ],
      total: 1,
    });
    await Promise.resolve();
    await Promise.resolve();
    expect(screen.getByText('beta-spec.md')).toBeInTheDocument();
    expect(screen.queryByText('alpha-stale-ref.md')).not.toBeInTheDocument();
  });

  it('guards fresh editors across A->B->A and Cancel->Edit against old saves, ignores stale openRefById, and keeps pending refs alive on same-slug reselect', async () => {
    let resolveSave1!: (val: { workstream: Workstream }) => void;
    let resolveSave2!: (val: { workstream: Workstream }) => void;
    let resolveRefs!: (val: { refs: WorkstreamRefMeta[]; total: number }) => void;
    let resolveRefDoc!: (val: { ref: WorkstreamRef }) => void;
    let revA = 'rev-gen-1';

    const makeWsA = () =>
      makeWorkstream({
        id: 'ws_gen_a',
        slug: 'gen-a',
        title: 'Gen Alpha',
        goal: 'Alpha goal',
        revision: revA,
      });
    const wsB = makeWorkstream({
      id: 'ws_gen_b',
      slug: 'gen-b',
      title: 'Gen Beta',
      goal: 'Beta goal',
      revision: 'rev-gen-b',
    });

    vi.spyOn(api, 'listWorkstreams').mockResolvedValue({
      workstreams: [
        makeSummary({ id: 'ws_gen_a', slug: 'gen-a', title: 'Gen Alpha', status: 'active' }),
        makeSummary({ id: 'ws_gen_b', slug: 'gen-b', title: 'Gen Beta', status: 'active' }),
      ],
    });
    vi.spyOn(api, 'graphOverview').mockResolvedValue({
      nodes: [],
      edges: [],
      init_keys: [],
      domain_counts: {},
    });
    const detailSpy = vi.spyOn(api, 'getWorkstreamDetail').mockImplementation(async (slug) => ({
      workstream: slug === 'gen-a' ? makeWsA() : wsB,
      refs_total: 1,
      refs_preview: [],
      todos: [],
      learnings: [],
      learnings_total: 0,
      timeline: [],
    }));
    let saveCalls = 0;
    vi.spyOn(api, 'manageWorkstream').mockImplementation(() => {
      saveCalls += 1;
      if (saveCalls === 1) {
        return new Promise((res) => {
          resolveSave1 = res;
        });
      }
      return new Promise((res) => {
        resolveSave2 = res;
      });
    });
    const refsSpy = vi.spyOn(api, 'listWorkstreamRefs').mockImplementation(
      () =>
        new Promise((res) => {
          resolveRefs = res;
        })
    );
    vi.spyOn(api, 'getWorkstreamRef').mockImplementation(
      () =>
        new Promise((res) => {
          resolveRefDoc = res;
        })
    );

    render(<WorkstreamsView initialSlug="gen-a" refreshTick={0} onOpenMemory={vi.fn()} />);

    await waitFor(() => {
      const heading = screen.getByRole('heading', { name: 'Gen Alpha' });
      expect(heading).toBeInTheDocument();
      // Header title container enforces sm:min-w-[320px] so wide tab bars wrap instead of crushing the title
      expect(heading.closest('div.flex-1')?.className).toContain('sm:min-w-[320px]');
    });

    // 1. A -> Save (delayed) -> B -> A -> fresh Edit Doc -> release old Save -> fresh draft survives!
    fireEvent.click(screen.getByRole('button', { name: /Edit Doc/i }));
    fireEvent.change(screen.getByPlaceholderText('Workstream goal'), {
      target: { value: 'First save goal' },
    });
    fireEvent.click(screen.getByRole('button', { name: /^Save$/ }));

    fireEvent.click(screen.getByText('Gen Beta').closest('button')!);
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Gen Beta' })).toBeInTheDocument();
    });
    fireEvent.click(screen.getAllByText('Gen Alpha')[0].closest('button')!);
    await waitFor(() => {
      const heading = screen.getByRole('heading', { name: 'Gen Alpha' });
      expect(heading).toBeInTheDocument();
      // Header title container enforces sm:min-w-[320px] so wide tab bars wrap instead of crushing the title
      expect(heading.closest('div.flex-1')?.className).toContain('sm:min-w-[320px]');
    });
    fireEvent.click(screen.getByRole('button', { name: /Edit Doc/i }));
    fireEvent.change(screen.getByPlaceholderText('Workstream goal'), {
      target: { value: 'Second fresh draft must survive' },
    });

    revA = 'rev-gen-2';
    resolveSave1({ workstream: makeWsA() });
    await waitFor(() => {
      expect(screen.getByRole('alert')).toHaveTextContent(
        /Updated remotely while you were editing/
      );
    });
    expect(screen.getByPlaceholderText('Workstream goal')).toHaveValue(
      'Second fresh draft must survive'
    );

    // 2. Same workstream: Save (delayed) -> Cancel -> reopen Edit Doc -> release old Save -> new draft survives!
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    fireEvent.click(screen.getByRole('button', { name: /Edit Doc/i }));
    fireEvent.click(screen.getByRole('button', { name: /^Save$/ }));
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    fireEvent.click(screen.getByRole('button', { name: /Edit Doc/i }));
    fireEvent.change(screen.getByPlaceholderText('Workstream goal'), {
      target: { value: 'New editor draft after cancel' },
    });

    revA = 'rev-gen-3';
    resolveSave2({ workstream: makeWsA() });
    await waitFor(() => {
      expect(screen.getByRole('alert')).toHaveTextContent(
        /Updated remotely while you were editing/
      );
    });
    expect(screen.getByPlaceholderText('Workstream goal')).toHaveValue(
      'New editor draft after cancel'
    );

    // 3. Pending refs GET -> click ALREADY-SELECTED Gen Alpha in sidebar -> release refs -> must NOT strand!
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    fireEvent.click(screen.getByRole('button', { name: /^References\b/i }));
    await waitFor(() => {
      expect(refsSpy).toHaveBeenCalledTimes(1);
    });
    fireEvent.click(screen.getAllByText('Gen Alpha')[0].closest('button')!);
    resolveRefs({
      refs: [
        {
          id: 'ref_same_1',
          workstream_id: 'ws_gen_a',
          name: 'same-selection-ref.md',
          description: 'Must not be stranded',
          kind: 'reference',
          content_bytes: 64,
          created_at: '2026-02-05T00:00:00Z',
          updated_at: '2026-02-05T00:00:00Z',
        },
      ],
      total: 1,
    });
    await waitFor(() => {
      expect(screen.getByText('same-selection-ref.md')).toBeInTheDocument();
      expect(screen.getByText('Showing 1 of 1')).toBeInTheDocument();
    });

    // 4. Delayed openRefById -> switch to Gen Beta -> resolve old ref doc -> ignored on Gen Beta!
    fireEvent.click(screen.getByText('same-selection-ref.md').closest('button')!);
    fireEvent.click(screen.getByText('Gen Beta').closest('button')!);
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Gen Beta' })).toBeInTheDocument();
    });
    resolveRefDoc({
      ref: {
        id: 'ref_same_1',
        workstream_id: 'ws_gen_a',
        name: 'same-selection-ref.md',
        description: 'Stale ref doc',
        kind: 'reference',
        content_md: 'STALE REF BODY MUST NOT APPEAR',
        content_bytes: 32,
        metadata: {},
        created_at: '2026-02-05T00:00:00Z',
        updated_at: '2026-02-05T00:00:00Z',
      },
    });
    await Promise.resolve();
    await Promise.resolve();
    expect(screen.queryByText('STALE REF BODY MUST NOT APPEAR')).not.toBeInTheDocument();

    // 5. Switching to a pending workstream hides stale detail ("Loading workstream…") and Todo 409 triggers onConflictReload
    let resolveAlphaAgain!: (v: Awaited<ReturnType<typeof api.getWorkstreamDetail>>) => void;
    detailSpy.mockImplementationOnce(
      () =>
        new Promise((res) => {
          resolveAlphaAgain = res;
        })
    );
    fireEvent.click(screen.getAllByText('Gen Alpha')[0].closest('button')!);
    expect(screen.getByText('Loading workstream…')).toBeInTheDocument();
    expect(screen.queryByRole('heading', { name: 'Gen Beta' })).not.toBeInTheDocument();
    const alphaTodo = makeTodo({
      id: 'tod_ws_occ',
      workstream_id: 'ws_gen_a',
      title: 'WS OCC Todo',
      revision: 'rev_ws_t1',
    });
    resolveAlphaAgain({
      workstream: makeWorkstream({ id: 'ws_gen_a', slug: 'gen-a', title: 'Gen Alpha' }),
      refs_total: 0,
      refs_preview: [],
      todos: [alphaTodo],
      learnings: [],
      learnings_total: 0,
      timeline: [],
    });
    await waitFor(() => {
      const heading = screen.getByRole('heading', { name: 'Gen Alpha' });
      expect(heading).toBeInTheDocument();
      // Header title container enforces sm:min-w-[320px] so wide tab bars wrap instead of crushing the title
      expect(heading.closest('div.flex-1')?.className).toContain('sm:min-w-[320px]');
    });
    fireEvent.click(screen.getByRole('button', { name: /Overview & Timeline/ }));
    await waitFor(() => {
      expect(screen.getByText('WS OCC Todo')).toBeInTheDocument();
    });
    const alphaTodoV2 = { ...alphaTodo, revision: 'rev_ws_t2', title: 'WS OCC Todo Remote' };
    detailSpy.mockResolvedValueOnce({
      workstream: makeWorkstream({ id: 'ws_gen_a', slug: 'gen-a', title: 'Gen Alpha' }),
      refs_total: 0,
      refs_preview: [],
      todos: [alphaTodoV2],
      learnings: [],
      learnings_total: 0,
      timeline: [],
    });
    vi.spyOn(api, 'manageTodo').mockRejectedValueOnce(new ApiError(409, 'Todo OCC conflict'));
    fireEvent.click(screen.getByRole('button', { name: 'Edit todo WS OCC Todo' }));
    fireEvent.click(screen.getByRole('button', { name: 'Save todo changes' }));
    await waitFor(() => {
      expect(screen.getByRole('alert')).toHaveTextContent(/409 Conflict/i);
    });
  });
});
