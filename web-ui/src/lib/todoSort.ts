import type { Todo, WorkstreamSummary } from '../types';

export type TodoSortMode = 'recent' | 'priority';
export type TodoGroupMode = 'flat' | 'stream';

export interface TodoWorkstreamGroup {
  key: string;
  workstreamId: string | null;
  slug: string | null;
  label: string;
  todos: Todo[];
}

const isClosedTodo = (status: string) => status === 'done' || status === 'cancelled';

export function sortTodos(todos: Todo[], mode: TodoSortMode): Todo[] {
  return [...todos].sort((a, b) => {
    const closedDiff = Number(isClosedTodo(a.status)) - Number(isClosedTodo(b.status));
    if (closedDiff !== 0) return closedDiff;
    if (mode === 'priority') {
      if (a.priority !== b.priority) return a.priority - b.priority;
      return b.updated_at.localeCompare(a.updated_at) || b.created_at.localeCompare(a.created_at);
    }
    const timeDiff =
      b.updated_at.localeCompare(a.updated_at) || b.created_at.localeCompare(a.created_at);
    if (timeDiff !== 0) return timeDiff;
    return a.priority - b.priority;
  });
}

export function groupTodosByWorkstream(
  todos: Todo[],
  wsById: Map<string, Pick<WorkstreamSummary, 'id' | 'slug' | 'title'>>
): TodoWorkstreamGroup[] {
  const byKey = new Map<string, TodoWorkstreamGroup>();
  const standalone: Todo[] = [];

  for (const todo of todos) {
    const ws = todo.workstream_id ? wsById.get(todo.workstream_id) : undefined;
    if (!ws) {
      standalone.push(todo);
      continue;
    }
    let group = byKey.get(ws.id);
    if (!group) {
      group = {
        key: ws.id,
        workstreamId: ws.id,
        slug: ws.slug,
        label: ws.title || ws.slug,
        todos: [],
      };
      byKey.set(ws.id, group);
    }
    group.todos.push(todo);
  }

  const groups = Array.from(byKey.values());
  if (standalone.length > 0) {
    groups.push({
      key: '__standalone__',
      workstreamId: null,
      slug: null,
      label: 'Standalone',
      todos: standalone,
    });
  }
  return groups;
}

export function todoPriorityBadgeClass(priority: number): string {
  if (priority <= 1) {
    return 'bg-rose-500/15 text-rose-700 dark:text-rose-300';
  }
  if (priority === 2) {
    return 'bg-indigo-500/12 text-indigo-700 dark:text-indigo-300';
  }
  return 'bg-[var(--bg-subtle)] text-[var(--ink-muted)]';
}
