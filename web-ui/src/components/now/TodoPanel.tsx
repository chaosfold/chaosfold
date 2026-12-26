import { CLI_BIN } from '../../branding';
import {
  AlertOctagon,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  FolderKanban,
  Search,
} from 'lucide-react';
import type {
  TodoGroupMode,
  TodoSortMode,
  TodoWorkstreamGroup,
} from '../../lib/todoSort';
import type { TodoHandlerWorkstream } from '../../lib/workstreamDag';
import type { Todo, TodoAttachment, WorkstreamSummary } from '../../types';
import type { TodoFilterMode } from './nowSelectors';
import { TodoCard } from './TodoCard';
import { TodoComposer } from './TodoComposer';

const TODO_FILTERS: readonly TodoFilterMode[] = ['open', 'blocked', 'done', 'all'];

function TodoFilterControls({
  todoSearch,
  todoFilter,
  todoSort,
  todoGroupMode,
  onChangeSearch,
  onSelectFilter,
  onSelectSort,
  onSelectGroupMode,
}: {
  todoSearch: string;
  todoFilter: TodoFilterMode;
  todoSort: TodoSortMode;
  todoGroupMode: TodoGroupMode;
  onChangeSearch: (value: string) => void;
  onSelectFilter: (filter: TodoFilterMode) => void;
  onSelectSort: (sort: TodoSortMode) => void;
  onSelectGroupMode: (mode: TodoGroupMode) => void;
}) {
  return (
    <>
      <div className="mt-3 relative">
        <Search className="pointer-events-none absolute left-2.5 top-2 h-3.5 w-3.5 text-[var(--ink-muted)]" />
        <input
          aria-label="Filter todos"
          value={todoSearch}
          onChange={(e) => onChangeSearch(e.target.value)}
          placeholder="Filter todos by title, detail, or tod_… ID"
          className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] py-1.5 pl-8 pr-3 text-xs focus:border-indigo-400 focus:outline-none"
        />
      </div>
      <div className="mt-2 flex flex-wrap items-center gap-2">
        <div
          role="tablist"
          aria-label="Filter todos by status"
          className="flex min-w-0 flex-1 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-0.5 text-[11px]"
        >
          {TODO_FILTERS.map((f) => (
            <button
              key={f}
              onClick={() => onSelectFilter(f)}
              className={`flex-1 rounded-md px-2 py-0.5 capitalize transition ${
                todoFilter === f
                  ? 'bg-[var(--bg-surface)] font-medium shadow-xs'
                  : 'text-[var(--ink-muted)] hover:text-[var(--ink-primary)]'
              }`}
            >
              {f}
            </button>
          ))}
        </div>
        <div
          role="group"
          aria-label="Sort todos"
          className="flex shrink-0 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-0.5 text-[11px]"
        >
          {(['recent', 'priority'] as const).map((mode) => (
            <button
              key={mode}
              type="button"
              aria-pressed={todoSort === mode}
              onClick={() => onSelectSort(mode)}
              className={`rounded-md px-2 py-0.5 capitalize transition ${
                todoSort === mode
                  ? 'bg-[var(--bg-surface)] font-medium shadow-xs'
                  : 'text-[var(--ink-muted)] hover:text-[var(--ink-primary)]'
              }`}
            >
              {mode === 'recent' ? 'Recent' : 'Priority'}
            </button>
          ))}
        </div>
        <div
          role="group"
          aria-label="Group todos"
          className="flex shrink-0 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-0.5 text-[11px]"
        >
          {(['flat', 'stream'] as const).map((mode) => (
            <button
              key={mode}
              type="button"
              aria-pressed={todoGroupMode === mode}
              onClick={() => onSelectGroupMode(mode)}
              className={`rounded-md px-2 py-0.5 transition ${
                todoGroupMode === mode
                  ? 'bg-[var(--bg-surface)] font-medium shadow-xs'
                  : 'text-[var(--ink-muted)] hover:text-[var(--ink-primary)]'
              }`}
            >
              {mode === 'flat' ? 'Flat' : 'By Stream'}
            </button>
          ))}
        </div>
      </div>
    </>
  );
}

function TodoGroupSection({
  group,
  collapsed,
  onToggleGroup,
  onOpenWorkstream,
  renderCard,
}: {
  group: TodoWorkstreamGroup;
  collapsed: boolean;
  onToggleGroup: (key: string) => void;
  onOpenWorkstream: (slug: string, mode?: 'overview' | 'canvas' | 'refs') => void;
  renderCard: (t: Todo) => React.ReactNode;
}) {
  return (
    <div className="rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)]/45 p-2">
      <div className="flex items-center justify-between gap-2">
        <button
          type="button"
          aria-expanded={!collapsed}
          onClick={() => onToggleGroup(group.key)}
          className="flex min-w-0 flex-1 items-center gap-1.5 text-left text-xs font-semibold hover:text-indigo-600 dark:hover:text-indigo-400"
        >
          {collapsed ? (
            <ChevronRight className="h-3.5 w-3.5 shrink-0 text-[var(--ink-muted)]" />
          ) : (
            <ChevronDown className="h-3.5 w-3.5 shrink-0 text-[var(--ink-muted)]" />
          )}
          <FolderKanban className="h-3.5 w-3.5 shrink-0 text-emerald-500" />
          <span className="truncate">{group.label}</span>
          <span className="rounded-full bg-[var(--bg-subtle)] px-1.5 py-0.5 text-[10px] font-medium text-[var(--ink-muted)]">
            {group.todos.length}
          </span>
        </button>
        {group.slug && (
          <button
            type="button"
            onClick={() => onOpenWorkstream(group.slug!, 'overview')}
            className="font-mono-code shrink-0 rounded-md border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2 py-0.5 text-[10px] text-[var(--ink-secondary)] hover:border-indigo-400 hover:text-indigo-600"
          >
            {group.slug} →
          </button>
        )}
      </div>
      {!collapsed && <div className="mt-2 space-y-1.5 pl-1">{group.todos.map(renderCard)}</div>}
    </div>
  );
}

export function TodoPanel({
  openTodosCount,
  blockedTodosCount,
  activeWorkstreams,
  filteredTodos,
  groupedTodos,
  wsById,
  todoHandlersById,
  todoFilter,
  todoSort,
  todoGroupMode,
  todoSearch,
  collapsedTodoGroups,
  expandedTodoIds,
  onSelectTodoFilter,
  onSelectTodoSort,
  onSelectTodoGroupMode,
  onChangeTodoSearch,
  onToggleTodoGroup,
  onToggleTodoExpand,
  onCreateTodo,
  onCycleTodo,
  onOpenTodoDoc,
  onEditTodo,
  onDeleteTodo,
  onOpenWorkstream,
}: {
  openTodosCount: number;
  blockedTodosCount: number;
  activeWorkstreams: WorkstreamSummary[];
  filteredTodos: Todo[];
  groupedTodos: TodoWorkstreamGroup[];
  wsById: Map<string, WorkstreamSummary>;
  todoHandlersById: Map<string, TodoHandlerWorkstream[]>;
  todoFilter: TodoFilterMode;
  todoSort: TodoSortMode;
  todoGroupMode: TodoGroupMode;
  todoSearch: string;
  collapsedTodoGroups: Record<string, boolean>;
  expandedTodoIds: Record<string, boolean>;
  onSelectTodoFilter: (f: TodoFilterMode) => void;
  onSelectTodoSort: (s: TodoSortMode) => void;
  onSelectTodoGroupMode: (m: TodoGroupMode) => void;
  onChangeTodoSearch: (q: string) => void;
  onToggleTodoGroup: (key: string) => void;
  onToggleTodoExpand: (id: string) => void;
  onCreateTodo: (args: {
    title: string;
    priority: number;
    workstreamId: string;
    attachments: TodoAttachment[];
  }) => Promise<void>;
  onCycleTodo: (t: Todo) => void;
  onOpenTodoDoc: (t: Todo) => void;
  onEditTodo: (t: Todo) => void;
  onDeleteTodo: (todo: Todo) => void;
  onOpenWorkstream: (slug: string, mode?: 'overview' | 'canvas' | 'refs') => void;
}) {
  const renderCard = (t: Todo) => (
    <TodoCard
      key={t.id}
      todo={t}
      linkedWs={t.workstream_id ? wsById.get(t.workstream_id) : undefined}
      handlers={todoHandlersById.get(t.id) ?? []}
      expanded={Boolean(expandedTodoIds[t.id])}
      onCycle={onCycleTodo}
      onToggleExpand={onToggleTodoExpand}
      onOpenDoc={onOpenTodoDoc}
      onEdit={onEditTodo}
      onDelete={onDeleteTodo}
      onOpenWorkstream={onOpenWorkstream}
    />
  );

  return (
    <section className="flex min-h-0 flex-col rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4 lg:col-span-5">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex items-center gap-2">
          <CheckCircle2 className="h-4 w-4 text-amber-600 dark:text-amber-400" />
          <h2 className="text-sm font-semibold">Todo &amp; Blocker List</h2>
        </div>
        <div className="flex items-center gap-1.5 text-[11px]">
          <span className="rounded-full bg-[var(--bg-subtle)] px-2 py-0.5 font-medium">
            {openTodosCount} open
          </span>
          {blockedTodosCount > 0 && (
            <span className="inline-flex items-center gap-1 rounded-full bg-rose-500/15 px-2 py-0.5 font-medium text-rose-700 dark:text-rose-300">
              <AlertOctagon className="h-3 w-3" /> {blockedTodosCount} blocked
            </span>
          )}
        </div>
      </div>

      <TodoComposer activeWorkstreams={activeWorkstreams} onCreateTodo={onCreateTodo} />

      <TodoFilterControls
        todoSearch={todoSearch}
        todoFilter={todoFilter}
        todoSort={todoSort}
        todoGroupMode={todoGroupMode}
        onChangeSearch={onChangeTodoSearch}
        onSelectFilter={onSelectTodoFilter}
        onSelectSort={onSelectTodoSort}
        onSelectGroupMode={onSelectTodoGroupMode}
      />

      <div className="mt-2.5 max-h-[560px] min-h-0 flex-1 space-y-2 overflow-y-auto pb-1 pr-1 lg:max-h-none">
        {filteredTodos.length === 0 ? (
          <div className="rounded-xl border border-dashed border-[var(--border-hairline)] px-4 py-10 text-center text-xs text-[var(--ink-muted)]">
            <p className="font-medium text-[var(--ink-secondary)]">No Todos in this view</p>
            <p className="mt-1">
              Add a next step above or let Agents push blockers via{' '}
              <code className="font-mono-code">{CLI_BIN} todo create</code>.
            </p>
          </div>
        ) : todoGroupMode === 'flat' ? (
          filteredTodos.map(renderCard)
        ) : (
          groupedTodos.map((group) => (
            <TodoGroupSection
              key={group.key}
              group={group}
              collapsed={Boolean(collapsedTodoGroups[group.key])}
              onToggleGroup={onToggleTodoGroup}
              onOpenWorkstream={onOpenWorkstream}
              renderCard={renderCard}
            />
          ))
        )}
      </div>
    </section>
  );
}
