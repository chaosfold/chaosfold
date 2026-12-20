import { describe, it, expect } from 'vitest';
import { groupTodosByWorkstream, sortTodos, todoPriorityBadgeClass } from './todoSort';
import type { Todo } from '../types';

function makeTodo(overrides: Partial<Todo>): Todo {
  return {
    id: 't1',
    scope_id: 'personal',
    workstream_id: null,
    title: 'Task',
    description: '',
    status: 'inbox',
    priority: 2,
    due_at: null,
    source: 'user',
    blocker_reason: '',
    tags: [],
    revision: 'r1',
    created_at: '2026-01-27T00:00:00Z',
    updated_at: '2026-01-27T00:00:00Z',
    ...overrides,
  };
}

describe('todoSort', () => {
  it('sorts open before closed and supports recent-first (default) and priority modes with deterministic tie-breakers', () => {
    const doneNewest = makeTodo({
      id: 'done-new',
      status: 'done',
      priority: 0,
      updated_at: '2026-01-29T10:00:00Z',
    });
    const cancelledOld = makeTodo({
      id: 'cancel-old',
      status: 'cancelled',
      priority: 1,
      updated_at: '2026-01-28T10:00:00Z',
    });
    const openNewestP3 = makeTodo({
      id: 'open-new-p3',
      status: 'inbox',
      priority: 3,
      created_at: '2026-01-29T05:00:00Z',
      updated_at: '2026-01-29T05:00:00Z',
    });
    const openSameUpdatedNewerCreatedP2 = makeTodo({
      id: 'open-tie-created-new',
      status: 'next',
      priority: 2,
      created_at: '2026-01-29T04:00:00Z',
      updated_at: '2026-01-29T04:00:00Z',
    });
    const openSameUpdatedOlderCreatedP1 = makeTodo({
      id: 'open-tie-created-old',
      status: 'next',
      priority: 1,
      created_at: '2026-01-29T03:00:00Z',
      updated_at: '2026-01-29T04:00:00Z',
    });
    const openExactSameTimestampsP0 = makeTodo({
      id: 'open-exact-p0',
      status: 'in_progress',
      priority: 0,
      created_at: '2026-01-29T03:00:00Z',
      updated_at: '2026-01-29T04:00:00Z',
    });
    const openOlderP1 = makeTodo({
      id: 'open-old-p1',
      status: 'inbox',
      priority: 1,
      created_at: '2026-01-28T01:00:00Z',
      updated_at: '2026-01-28T01:00:00Z',
    });

    const input = [
      doneNewest,
      cancelledOld,
      openOlderP1,
      openSameUpdatedOlderCreatedP1,
      openExactSameTimestampsP0,
      openSameUpdatedNewerCreatedP2,
      openNewestP3,
    ];

    expect(sortTodos(input, 'recent').map((t) => t.id)).toEqual([
      'open-new-p3',
      'open-tie-created-new',
      'open-exact-p0',
      'open-tie-created-old',
      'open-old-p1',
      'done-new',
      'cancel-old',
    ]);

    expect(sortTodos(input, 'priority').map((t) => t.id)).toEqual([
      'open-exact-p0',
      'open-tie-created-old',
      'open-old-p1',
      'open-tie-created-new',
      'open-new-p3',
      'done-new',
      'cancel-old',
    ]);

    // Tie-break on created_at inside priority mode when priority & updated_at match
    const samePrioAndUpdatedA = makeTodo({
      id: 'pa',
      priority: 1,
      updated_at: '2026-01-29T01:00:00Z',
      created_at: '2026-01-27T00:00:00Z',
    });
    const samePrioAndUpdatedB = makeTodo({
      id: 'pb',
      priority: 1,
      updated_at: '2026-01-29T01:00:00Z',
      created_at: '2026-01-28T00:00:00Z',
    });
    expect(sortTodos([samePrioAndUpdatedA, samePrioAndUpdatedB], 'priority').map((t) => t.id)).toEqual([
      'pb',
      'pa',
    ]);
  });

  it('returns distinct badge classes for P0/P1, P2, and P3+', () => {
    expect(todoPriorityBadgeClass(0)).toContain('rose');
    expect(todoPriorityBadgeClass(1)).toContain('rose');
    expect(todoPriorityBadgeClass(2)).toContain('indigo');
    expect(todoPriorityBadgeClass(3)).toContain('var(--bg-subtle)');
  });

  it('groups todos by workstream in order of first appearance with a trailing Standalone group', () => {
    const wsMap = new Map([
      ['ws-1', { id: 'ws-1', slug: 'alpha-stream', title: 'Alpha Stream' }],
      ['ws-2', { id: 'ws-2', slug: 'beta-stream', title: '' }],
    ]);

    expect(groupTodosByWorkstream([], wsMap)).toEqual([]);

    const groups = groupTodosByWorkstream(
      [
        makeTodo({ id: 't1', workstream_id: 'ws-1' }),
        makeTodo({ id: 't-lone', workstream_id: null }),
        makeTodo({ id: 't2', workstream_id: 'ws-2' }),
        makeTodo({ id: 't3', workstream_id: 'ws-1' }),
        makeTodo({ id: 't-missing', workstream_id: 'ws-unknown' }),
      ],
      wsMap
    );

    expect(groups.map((g) => ({ key: g.key, slug: g.slug, label: g.label, ids: g.todos.map((t) => t.id) }))).toEqual([
      { key: 'ws-1', slug: 'alpha-stream', label: 'Alpha Stream', ids: ['t1', 't3'] },
      { key: 'ws-2', slug: 'beta-stream', label: 'beta-stream', ids: ['t2'] },
      { key: '__standalone__', slug: null, label: 'Standalone', ids: ['t-lone', 't-missing'] },
    ]);

    // When all todos are linked, no Standalone group is appended
    const linkedOnly = groupTodosByWorkstream([makeTodo({ id: 't1', workstream_id: 'ws-1' })], wsMap);
    expect(linkedOnly).toHaveLength(1);
    expect(linkedOnly[0].key).toBe('ws-1');
  });
});
