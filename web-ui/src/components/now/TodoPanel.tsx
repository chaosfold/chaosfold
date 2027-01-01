import {
  AlertOctagon,
  Check,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  Copy,
  FolderKanban,
  Search,
  Sparkles,
} from 'lucide-react';
import { CLI_BIN } from '../../branding';
import { useGuardedCopy } from '../useGuardedCopy';
import type {
  TodoGroupMode,
  TodoSortMode,
  TodoWorkstreamGroup,
} from '../../lib/todoSort';
import type { TodoHandlerWorkstream } from '../../lib/workstreamDag';
import type { Todo, WorkstreamSummary } from '../../types';
import type { TodoFilterMode } from './nowSelectors';
import { TodoCard } from './TodoCard';

const TODO_FILTERS: readonly TodoFilterMode[] = ['open', 'blocked', 'done', 'all'];
const AGENT_TODO_PROMPT = 'Record this plan as a Chaosfold todo';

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
              type="button"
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

function TodoAgentOnboardingCard({ scopeGen }: { scopeGen: number }) {
  const copy = useGuardedCopy(scopeGen);
  const copied = copy.copiedId === 'todo-onboarding';

  return (
    <div className="rounded-xl border border-dashed border-[var(--border-hairline)] bg-[var(--bg-canvas)]/55 px-4 py-6 text-center text-xs text-[var(--ink-secondary)]">
      <div className="mx-auto inline-flex items-center gap-1.5 rounded-full bg-indigo-500/10 px-2.5 py-0.5 text-[11px] font-medium text-indigo-700 dark:text-indigo-300">
        <Sparkles className="h-3 w-3" /> Agent-First Todo Inbox
      </div>
      <p className="mt-2 font-medium text-[var(--ink-primary)]">
        No todos yet — ask your coding agent to capture plans and blockers
      </p>
      <p className="mt-1 text-[11px] text-[var(--ink-muted)]">
        Agents push structured todos via{' '}
        <code className="font-mono-code">{CLI_BIN} todo create</code>; use this board to triage
        priority, advance status, or inspect full specs.
      </p>
      <div className="mt-3 flex flex-col items-center gap-2">
        <button
          type="button"
          disabled={copy.copying}
          onClick={() => void copy.runCopy('todo-onboarding', AGENT_TODO_PROMPT, 'prompt')}
          className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-3 py-1.5 text-[11px] font-medium text-[var(--ink-primary)] hover:border-indigo-400 disabled:cursor-not-allowed disabled:opacity-50"
        >
          {copied ? <Check className="h-3.5 w-3.5 text-emerald-500" /> : <Copy className="h-3.5 w-3.5" />}
          {copied ? 'Copied prompt' : `Copy prompt: "${AGENT_TODO_PROMPT}"`}
        </button>
        {copy.copyError && (
          <span role="alert" className="text-[11px] text-rose-600 dark:text-rose-400">
            {copy.copyError}
          </span>
        )}
      </div>
    </div>
  );
}

export function TodoPanel({
  scopeGen = 0,
  loaded = false,
  loadFailed = false,
  totalTodosCount = 0,
  openTodosCount,
  blockedTodosCount,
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
  busyTodoIds,
  onSelectTodoFilter,
  onSelectTodoSort,
  onSelectTodoGroupMode,
  onChangeTodoSearch,
  onToggleTodoGroup,
  onToggleTodoExpand,
  onCycleTodo,
  onChangeTodoPriority,
  onOpenTodoDoc,
  onDeleteTodo,
  onOpenWorkstream,
}: {
  scopeGen?: number;
  loaded?: boolean;
  loadFailed?: boolean;
  totalTodosCount?: number;
  openTodosCount: number;
  blockedTodosCount: number;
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
  busyTodoIds?: Set<string>;
  onSelectTodoFilter: (f: TodoFilterMode) => void;
  onSelectTodoSort: (s: TodoSortMode) => void;
  onSelectTodoGroupMode: (m: TodoGroupMode) => void;
  onChangeTodoSearch: (q: string) => void;
  onToggleTodoGroup: (key: string) => void;
  onToggleTodoExpand: (id: string) => void;
  onCycleTodo: (t: Todo) => void;
  onChangeTodoPriority: (t: Todo, priority: number) => void;
  onOpenTodoDoc: (t: Todo) => void;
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
      busy={busyTodoIds?.has(t.id) ?? false}
      onCycle={onCycleTodo}
      onChangePriority={onChangeTodoPriority}
      onToggleExpand={onToggleTodoExpand}
      onOpenDoc={onOpenTodoDoc}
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
            {loadFailed ? 'unavailable' : !loaded ? '— open' : `${openTodosCount} open`}
          </span>
          {blockedTodosCount > 0 && (
            <span className="inline-flex items-center gap-1 rounded-full bg-rose-500/15 px-2 py-0.5 font-medium text-rose-700 dark:text-rose-300">
              <AlertOctagon className="h-3 w-3" /> {blockedTodosCount} blocked
            </span>
          )}
        </div>
      </div>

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

      <div
        className={`mt-2.5 max-h-[560px] min-h-0 flex-1 overflow-y-auto pb-1 pr-1 lg:max-h-none ${
          filteredTodos.length === 0 ? 'flex flex-col' : 'space-y-2'
        }`}
      >
        {filteredTodos.length === 0 ? (
          <div className="my-auto">
            {loadFailed ? (
              <div className="rounded-xl border border-dashed border-[var(--border-hairline)] px-4 py-10 text-center text-xs text-[var(--ink-muted)]">
                <p className="font-medium text-[var(--ink-secondary)]">Unable to load Todos</p>
                <p className="mt-1">Retry loading the board above to restore Todo state.</p>
              </div>
            ) : !loaded ? (
              <div className="rounded-xl border border-dashed border-[var(--border-hairline)] px-4 py-10 text-center text-xs text-[var(--ink-muted)]">
                Loading todos…
              </div>
            ) : totalTodosCount === 0 ? (
              <TodoAgentOnboardingCard scopeGen={scopeGen} />
            ) : (
              <div className="rounded-xl border border-dashed border-[var(--border-hairline)] px-4 py-10 text-center text-xs text-[var(--ink-muted)]">
                <p className="font-medium text-[var(--ink-secondary)]">No Todos in this view</p>
                <p className="mt-1">Adjust your status filter or search query to inspect other todos.</p>
              </div>
            )}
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
