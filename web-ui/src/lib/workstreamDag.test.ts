import { describe, expect, it } from 'vitest';
import {
  buildSidebarWorkstreamGroups,
  buildTodoHandlerMap,
  computeDagLayout,
  deriveSummaryReadiness,
  getConnectedDagIds,
  isClosedWsStatus,
  readinessBadgeMeta,
  resolveTodoUnassignedInfo,
} from './workstreamDag';
import type { WorkstreamSubDag, WorkstreamSummary } from '../types';

function makeWs(overrides: Partial<WorkstreamSummary>): WorkstreamSummary {
  return {
    id: 'ws_default',
    scope_id: 'personal',
    slug: 'default-ws',
    title: 'Default WS',
    status: 'active',
    goal: 'Goal',
    repo_refs: [],
    revision: 'rev1',
    created_at: '2026-01-27T00:00:00Z',
    updated_at: '2026-01-29T10:00:00Z',
    refs_count: 1,
    open_todos_count: 0,
    done_todos_count: 0,
    blocked_todos_count: 0,
    blockers_count: 0,
    blocker_preview: '',
    next_step_preview: '',
    stage_preview: '',
    latest_milestone: '',
    latest_milestone_at: null,
    state_bytes: 100,
    has_canvas: false,
    ...overrides,
  };
}

function makeDiamondDag(): WorkstreamSubDag {
  return {
    master_id: 'ws_master',
    master_slug: 'master',
    master_title: 'Master Campaign',
    waves: [['w1', 'w2'], ['w3'], ['w4']],
    nodes: [
      {
        id: 'ws_1',
        slug: 'w1',
        title: 'Wave 1 Done',
        status: 'completed',
        readiness: 'done',
        wave: 0,
        goal: 'First',
        parent_todo_id: 'tod_1',
        depends_on: [],
        depends_on_slugs: [],
        waiting_on: [],
        waiting_on_slugs: [],
        upstream_incomplete: false,
        blockers: [],
        open_todos_count: 0,
        done_todos_count: 2,
        blocked_todos_count: 0,
        latest_milestone: 'Done',
        updated_at: '2026-01-29T10:00:00Z',
        revision: 'r1',
      },
      {
        id: 'ws_2',
        slug: 'w2',
        title: 'Wave 1 Running',
        status: 'active',
        readiness: 'running',
        wave: 0,
        goal: 'Second',
        depends_on: [],
        depends_on_slugs: [],
        waiting_on: [],
        waiting_on_slugs: [],
        upstream_incomplete: false,
        blockers: [],
        open_todos_count: 1,
        done_todos_count: 1,
        blocked_todos_count: 0,
        latest_milestone: 'Testing',
        updated_at: '2026-01-29T11:00:00Z',
        revision: 'r2',
      },
      {
        id: 'ws_3',
        slug: 'w3',
        title: 'Wave 2 Waiting',
        status: 'planned',
        readiness: 'waiting',
        wave: 1,
        goal: 'Merge W1 + W2',
        depends_on: ['ws_1', 'ws_2'],
        depends_on_slugs: ['w1', 'w2'],
        waiting_on: ['ws_2'],
        waiting_on_slugs: ['w2'],
        upstream_incomplete: false,
        blockers: [],
        open_todos_count: 0,
        done_todos_count: 0,
        blocked_todos_count: 0,
        latest_milestone: '',
        updated_at: '2026-01-29T09:00:00Z',
        revision: 'r3',
      },
      {
        id: 'ws_4',
        slug: 'w4',
        title: 'Wave 3 Ready Side',
        status: 'planned',
        readiness: 'ready',
        wave: 2,
        goal: 'Final',
        depends_on: ['ws_3'],
        depends_on_slugs: ['w3'],
        waiting_on: [],
        waiting_on_slugs: [],
        upstream_incomplete: false,
        blockers: [],
        open_todos_count: 0,
        done_todos_count: 0,
        blocked_todos_count: 0,
        latest_milestone: '',
        updated_at: '2026-01-29T08:00:00Z',
        revision: 'r4',
      },
    ],
    edges: [
      { from_id: 'ws_1', from_slug: 'w1', to_id: 'ws_3', to_slug: 'w3', satisfied: true },
      { from_id: 'ws_2', from_slug: 'w2', to_id: 'ws_3', to_slug: 'w3', satisfied: false },
      { from_id: 'ws_3', from_slug: 'w3', to_id: 'ws_4', to_slug: 'w4', satisfied: false },
      { from_id: 'ws_ghost', from_slug: 'ghost', to_id: 'ws_4', to_slug: 'w4', satisfied: false },
    ],
    ready_to_launch: ['w4'],
    counts: { total: 4, done: 1, running: 1, ready: 1, waiting: 1 },
  };
}

describe('workstreamDag helpers', () => {
  it('classifies closed workstream statuses accurately', () => {
    expect(isClosedWsStatus('done')).toBe(true);
    expect(isClosedWsStatus('completed')).toBe(true);
    expect(isClosedWsStatus('archived')).toBe(true);
    expect(isClosedWsStatus('active')).toBe(false);
    expect(isClosedWsStatus('planned')).toBe(false);
  });

  it('tucks child workstreams under master, keeps legacy top-level planned visible in active mode, and surfaces matches on search', () => {
    const master = makeWs({
      id: 'ws_m',
      slug: 'master',
      title: 'Master Stream',
      refs_count: 10,
      updated_at: '2026-01-29T12:00:00Z',
    });
    const childRun = makeWs({
      id: 'ws_c1',
      slug: 'child-run',
      title: 'Child Running',
      status: 'active',
      parent_workstream_id: 'ws_m',
      updated_at: '2026-01-29T11:30:00Z',
    });
    const childPlan = makeWs({
      id: 'ws_c2',
      slug: 'child-plan',
      title: 'Child Planned',
      status: 'planned',
      parent_workstream_id: 'ws_m',
      updated_at: '2026-01-29T11:45:00Z',
    });
    const childDone = makeWs({
      id: 'ws_c3',
      slug: 'child-done',
      title: 'Child Done',
      status: 'completed',
      parent_workstream_id: 'ws_m',
      updated_at: '2026-01-29T11:50:00Z',
    });
    const childRun2 = makeWs({
      id: 'ws_c4',
      slug: 'child-run-newer',
      title: 'Child Running Newer',
      status: 'active',
      parent_workstream_id: 'ws_m',
      updated_at: '2026-01-29T11:55:00Z',
    });
    const standalonePlanned = makeWs({
      id: 'ws_sp',
      slug: 'standalone-planned',
      title: 'Standalone Planned',
      status: 'planned',
      updated_at: '2026-01-29T09:00:00Z',
    });
    const closedMaster = makeWs({
      id: 'ws_cm',
      slug: 'closed-master',
      title: 'Closed Master',
      status: 'done',
      refs_count: 25,
      updated_at: '2026-01-29T08:00:00Z',
    });
    const orphanChild = makeWs({
      id: 'ws_oc',
      slug: 'orphan-child',
      title: 'Orphan Child',
      status: 'active',
      parent_workstream_id: 'ws_missing',
      updated_at: '2026-01-29T07:00:00Z',
    });
    const all = [
      master,
      childRun,
      childPlan,
      childDone,
      childRun2,
      standalonePlanned,
      closedMaster,
      orphanChild,
    ];

    // Active mode without search: children tucked under master, closed hidden, legacy top-level planned stays visible
    const activeGroups = buildSidebarWorkstreamGroups(all, 'active', '', 'recent', 'master');
    expect(activeGroups.map((g) => g.workstream.slug)).toEqual([
      'master',
      'standalone-planned',
      'orphan-child',
    ]);
    expect(activeGroups[0].children.map((c) => c.slug)).toEqual([
      'child-run-newer',
      'child-run',
      'child-plan',
      'child-done',
    ]);

    // Done mode sorted by refs
    const doneGroups = buildSidebarWorkstreamGroups(all, 'done', '', 'refs', '');
    expect(doneGroups.map((g) => g.workstream.slug)).toEqual(['closed-master']);

    // All mode sorted by refs
    const allByRefs = buildSidebarWorkstreamGroups(all, 'all', '', 'refs', '');
    expect(allByRefs[0].workstream.slug).toBe('closed-master');

    // Search mode surfaces tucked child directly with parentSlug (and respects active/done filters)
    const searchChild = buildSidebarWorkstreamGroups(all, 'active', 'child-plan', 'recent', '');
    expect(searchChild).toHaveLength(1);
    expect(searchChild[0].workstream.slug).toBe('child-plan');
    expect(searchChild[0].parentSlug).toBe('master');

    const searchDone = buildSidebarWorkstreamGroups(all, 'done', 'child', 'recent', '');
    expect(searchDone.map((g) => g.workstream.slug)).toEqual(['child-done']);

    const searchActiveHidesDone = buildSidebarWorkstreamGroups(
      all,
      'active',
      'child-done',
      'recent',
      ''
    );
    expect(searchActiveHidesDone).toHaveLength(0);

    const searchOrphan = buildSidebarWorkstreamGroups(all, 'active', 'orphan', 'recent', '');
    expect(searchOrphan[0].parentSlug).toBeNull();

    // Pinned top-level workstream sorts ahead of newer & higher-ref unpinned streams in both sort modes
    const pinnedOld = makeWs({
      id: 'ws_pinned_old',
      slug: 'pinned-old',
      title: 'Pinned Old',
      status: 'active',
      pinned: true,
      refs_count: 1,
      updated_at: '2025-12-28T00:00:00Z',
    });
    const withPinned = [...all, pinnedOld];
    expect(
      buildSidebarWorkstreamGroups(withPinned, 'active', '', 'recent', '')[0].workstream.slug
    ).toBe('pinned-old');
    expect(
      buildSidebarWorkstreamGroups(withPinned, 'all', '', 'refs', '')[0].workstream.slug
    ).toBe('pinned-old');
  });

  it('computes deterministic wave layouts, readiness badges, and connected hover subgraphs', () => {
    expect(readinessBadgeMeta('done').label).toBe('Done');
    expect(readinessBadgeMeta('running').label).toBe('Running');
    expect(readinessBadgeMeta('ready').label).toBe('Ready');
    expect(readinessBadgeMeta('waiting').label).toBe('Waiting');

    const dag = makeDiamondDag();
    const compact = computeDagLayout(dag, true);
    expect(compact.waveCount).toBe(3);
    expect(compact.nodes).toHaveLength(4);
    expect(compact.edges).toHaveLength(3); // ghost edge skipped cleanly
    expect(compact.nodes[0].h).toBe(92);

    const full = computeDagLayout(dag, false);
    expect(full.nodes[0].h).toBe(112);

    const emptyLayout = computeDagLayout(
      {
        ...dag,
        waves: [],
        nodes: [],
        edges: [],
      },
      true
    );
    expect(emptyLayout.waveCount).toBe(0);
    expect(emptyLayout.nodes).toHaveLength(0);

    // Sparse wave (gap between wave 0 and wave 2) hits empty column fallback cleanly
    const sparse = computeDagLayout(
      {
        ...dag,
        nodes: [dag.nodes[0], dag.nodes[3]],
        edges: [],
      },
      true
    );
    expect(sparse.waveCount).toBe(3);

    // Connected upstream + downstream walk from w3 covers w1, w2, w3, w4
    const connected = getConnectedDagIds(dag, 'ws_3');
    expect([...connected].sort()).toEqual(['ws_1', 'ws_2', 'ws_3', 'ws_4']);
  });

  it('derives summary readiness, builds deduplicated sorted todo handler maps, and resolves unassigned badges', () => {
    const wsDone = makeWs({ id: 'ws_1', slug: 'w1', status: 'completed', parent_todo_id: 'tod_1' });
    const wsRunA = makeWs({ id: 'ws_run_a', slug: 'run-a', status: 'active', parent_todo_id: 'tod_multi' });
    const wsRunB = makeWs({ id: 'ws_run_b', slug: 'run-b', status: 'active', parent_todo_id: 'tod_multi' });
    const wsReady = makeWs({
      id: 'ws_ready',
      slug: 'plan-ready',
      status: 'planned',
      depends_on: ['ws_1'],
      parent_todo_id: 'tod_multi',
    });
    const wsWaitMissingDep = makeWs({
      id: 'ws_wait_dep',
      slug: 'plan-wait-dep',
      status: 'planned',
      depends_on: ['ws_missing'],
      parent_todo_id: 'tod_wait',
    });
    const wsWaitBlocked = makeWs({
      id: 'ws_wait_blk',
      slug: 'plan-wait-blk',
      status: 'planned',
      depends_on: undefined,
      blockers_count: 1,
      parent_todo_id: 'tod_wait',
    });
    const all = [wsDone, wsRunA, wsRunB, wsReady, wsWaitMissingDep, wsWaitBlocked];
    const byId = new Map(all.map((w) => [w.id, w]));

    expect(deriveSummaryReadiness(wsDone, byId)).toBe('done');
    expect(deriveSummaryReadiness(wsRunA, byId)).toBe('running');
    expect(deriveSummaryReadiness(wsReady, byId)).toBe('ready');
    expect(deriveSummaryReadiness(wsWaitMissingDep, byId)).toBe('waiting');
    expect(deriveSummaryReadiness(wsWaitBlocked, byId)).toBe('waiting');

    // Combining subDag (which already has ws_1 -> tod_1) + summaries deduplicates ws_1 and sorts by readiness then slug
    const dag = makeDiamondDag();
    const map = buildTodoHandlerMap(all, dag);
    expect(map.get('tod_1')).toHaveLength(1);
    expect(map.get('tod_1')![0].slug).toBe('w1');
    expect(map.get('tod_multi')!.map((h) => `${h.readiness}:${h.slug}`)).toEqual([
      'running:run-a',
      'running:run-b',
      'ready:plan-ready',
    ]);
    expect(map.get('tod_wait')!.map((h) => h.slug)).toEqual(['plan-wait-blk', 'plan-wait-dep']);

    // Unassigned badge resolution: closed/handled -> null; standalone -> No workstream; Master -> No sub-stream; flat ws -> null
    expect(resolveTodoUnassignedInfo('done', 0, null)).toBeNull();
    expect(resolveTodoUnassignedInfo('cancelled', 0, null)).toBeNull();
    expect(resolveTodoUnassignedInfo('next', 1, null)).toBeNull();
    expect(resolveTodoUnassignedInfo('next', 0, null)?.label).toBe('No workstream');
    expect(resolveTodoUnassignedInfo('next', 0, { hasChildren: true })?.label).toBe('No sub-stream');
    expect(resolveTodoUnassignedInfo('next', 0, { hasChildren: false })).toBeNull();
  });
});
