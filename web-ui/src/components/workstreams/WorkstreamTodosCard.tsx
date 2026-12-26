import { useEffect, useRef } from 'react';
import {
  AlertTriangle,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  Circle,
  Clock,
  Edit3,
  ListChecks,
  Search,
  Trash2,
} from 'lucide-react';
import { formatUpdatedMeta } from '../../lib/api';
import { todoPriorityBadgeClass, type TodoSortMode } from '../../lib/todoSort';
import { isClosedWsStatus, resolveTodoUnassignedInfo, type TodoHandlerWorkstream } from '../../lib/workstreamDag';
import type { Todo, TodoAttachment, Workstream } from '../../types';
import {
  handlePasteTodoImages,
  TodoAttachmentGallery,
  TodoImageUploadButton,
  TodoPendingAttachments,
} from '../TodoAttachments';
import { TodoDescriptionPreview, TodoWorkstreamBadges } from '../TodoDetailModal';

function WorkstreamBlockersBanner({
  detail,
  onClearBlockers,
}: {
  detail: Workstream;
  onClearBlockers: () => void;
}) {
  const blockers = detail.blockers ?? [];
  if ((blockers.length === 0 && detail.status !== 'blocked') || isClosedWsStatus(detail.status)) {
    return null;
  }
  return (
    <div className="mt-2.5 rounded-xl border border-rose-500/30 bg-rose-500/[0.06] px-2.5 py-2 text-xs">
      <div className="flex items-center justify-between gap-2 text-[10px] font-semibold uppercase tracking-wider text-rose-700 dark:text-rose-400">
        <span className="flex items-center gap-1">
          <AlertTriangle className="h-3 w-3" /> Active Blockers ({blockers.length})
        </span>
        <button
          type="button"
          onClick={onClearBlockers}
          title="Clear blockers and resume active status"
          aria-label="Clear workstream blockers"
          className="rounded-md border border-rose-500/30 bg-[var(--bg-surface)] px-2 py-0.5 text-[10px] font-medium normal-case tracking-normal text-rose-700 hover:border-emerald-500 hover:text-emerald-600 dark:text-rose-300"
        >
          Clear
        </button>
      </div>
      {blockers.length > 0 && (
        <ul className="mt-1 list-disc space-y-0.5 pl-4 text-[11px] text-[var(--ink-primary)]">
          {blockers.map((b, i) => (
            <li key={i}>{b}</li>
          ))}
        </ul>
      )}
    </div>
  );
}

function WorkstreamTodosFilters({
  wsTodoSearch,
  wsTodoFilter,
  wsTodoSort,
  onSearchChange,
  onFilterChange,
  onSortChange,
}: {
  wsTodoSearch: string;
  wsTodoFilter: 'open' | 'blocked' | 'done' | 'all';
  wsTodoSort: TodoSortMode;
  onSearchChange: (q: string) => void;
  onFilterChange: (f: 'open' | 'blocked' | 'done' | 'all') => void;
  onSortChange: (s: TodoSortMode) => void;
}) {
  return (
    <>
      <div className="mt-2.5 relative">
        <Search className="pointer-events-none absolute left-2.5 top-2 h-3.5 w-3.5 text-[var(--ink-muted)]" />
        <input
          aria-label="Filter workstream todos"
          value={wsTodoSearch}
          onChange={(e) => onSearchChange(e.target.value)}
          placeholder="Filter todos or tod_… ID"
          className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] py-1.5 pl-8 pr-2.5 text-xs focus:border-indigo-400 focus:outline-none"
        />
      </div>

      <div className="mt-2 flex flex-wrap items-center gap-2">
        <div
          role="tablist"
          aria-label="Filter workstream todos by status"
          className="flex min-w-0 flex-1 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-0.5 text-[11px]"
        >
          {(['open', 'blocked', 'done', 'all'] as const).map((f) => (
            <button
              key={f}
              type="button"
              onClick={() => onFilterChange(f)}
              className={`flex-1 rounded-md px-2 py-0.5 capitalize transition ${
                wsTodoFilter === f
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
          aria-label="Sort workstream todos"
          className="flex shrink-0 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-0.5 text-[11px]"
        >
          {([['recent', 'Recent'], ['priority', 'Priority']] as const).map(([mode, label]) => (
            <button
              key={mode}
              type="button"
              aria-pressed={wsTodoSort === mode}
              onClick={() => onSortChange(mode)}
              className={`rounded-md px-2 py-0.5 transition ${
                wsTodoSort === mode
                  ? 'bg-[var(--bg-surface)] font-medium shadow-xs'
                  : 'text-[var(--ink-muted)] hover:text-[var(--ink-primary)]'
              }`}
            >
              {label}
            </button>
          ))}
        </div>
      </div>
    </>
  );
}

interface WorkstreamTodoRowProps {
  todo: Todo;
  expanded: boolean;
  handlers: TodoHandlerWorkstream[];
  hasSubWorkstreams: boolean;
  onToggleStatus: (t: Todo) => void;
  onToggleExpand: (id: string) => void;
  onViewTodo: (t: Todo) => void;
  onEditTodo: (t: Todo) => void;
  onDeleteTodo: (t: Todo) => void;
  onOpenWorkstream: (slug: string) => void;
}

function WorkstreamTodoRow({
  todo: t,
  expanded,
  handlers,
  hasSubWorkstreams,
  onToggleStatus,
  onToggleExpand,
  onViewTodo,
  onEditTodo,
  onDeleteTodo,
  onOpenWorkstream,
}: WorkstreamTodoRowProps) {
  const unassigned = resolveTodoUnassignedInfo(t.status, handlers.length, {
    hasChildren: hasSubWorkstreams,
  });

  return (
    <div className="rounded-lg bg-[var(--bg-canvas)] p-2 text-xs">
      <div className="flex items-start gap-2">
        <button
          onClick={() => onToggleStatus(t)}
          className="mt-0.5 text-[var(--ink-muted)] hover:text-emerald-500"
        >
          {t.status === 'done' ? (
            <CheckCircle2 className="h-3.5 w-3.5 text-emerald-500" />
          ) : (
            <Circle className="h-3.5 w-3.5" />
          )}
        </button>
        <div className="min-w-0 flex-1">
          {t.description ? (
            <div>
              <button
                type="button"
                aria-expanded={expanded}
                onClick={() => onToggleExpand(`todo:${t.id}`)}
                className={`flex w-full items-start gap-1 text-left ${
                  t.status === 'done'
                    ? 'line-through opacity-50'
                    : 'hover:text-indigo-600 dark:hover:text-indigo-400'
                }`}
              >
                <span className="line-clamp-2 flex-1">{t.title}</span>
                {expanded ? (
                  <ChevronDown className="mt-0.5 h-3.5 w-3.5 shrink-0 text-[var(--ink-muted)]" />
                ) : (
                  <ChevronRight className="mt-0.5 h-3.5 w-3.5 shrink-0 text-[var(--ink-muted)]" />
                )}
              </button>
              {expanded && <TodoDescriptionPreview todo={t} onOpenDoc={onViewTodo} />}
            </div>
          ) : (
            <div className={`line-clamp-2 ${t.status === 'done' ? 'line-through opacity-50' : ''}`}>
              {t.title}
            </div>
          )}
          <div className="mt-1 flex flex-wrap items-center gap-1.5 text-[10px]">
            <span className={`rounded px-1.5 py-0.5 font-semibold ${todoPriorityBadgeClass(t.priority)}`}>
              P{t.priority}
            </span>
            <TodoWorkstreamBadges
              handlers={handlers}
              unassignedLabel={unassigned?.label}
              unassignedTitle={unassigned?.title}
              onOpenWorkstream={onOpenWorkstream}
            />
            <span
              title={formatUpdatedMeta(t.updated_at).full}
              className="inline-flex items-center gap-1 text-[var(--ink-muted)]"
            >
              <Clock className="h-2.5 w-2.5 shrink-0" />
              {formatUpdatedMeta(t.updated_at).short}
            </span>
          </div>
        </div>
        <div className="flex shrink-0 items-center gap-1">
          <button
            type="button"
            aria-label={`Edit todo ${t.title}`}
            onClick={() => onEditTodo(t)}
            className="rounded p-1 text-[var(--ink-muted)] hover:bg-[var(--bg-subtle)] hover:text-indigo-600"
            title="Edit todo"
          >
            <Edit3 className="h-3 w-3" />
          </button>
          <button
            type="button"
            aria-label={`Delete todo ${t.title}`}
            onClick={() => onDeleteTodo(t)}
            className="rounded p-1 text-[var(--ink-muted)] hover:bg-rose-500/10 hover:text-rose-600"
            title="Delete todo"
          >
            <Trash2 className="h-3 w-3" />
          </button>
        </div>
      </div>
      <TodoAttachmentGallery attachments={t.attachments} />
    </div>
  );
}

interface WorkstreamTodosCardProps {
  detail: Workstream;
  todos: Todo[];
  visibleTodos: Todo[];
  doneCount: number;
  openCount: number;
  openClaimedCount: number;
  hasSubWorkstreams: boolean;
  todoHandlersById: Map<string, TodoHandlerWorkstream[]>;
  expandedIds: Record<string, boolean>;
  quickTodo: string;
  quickTodoAttachments: TodoAttachment[];
  quickTodoErr: string | null;
  wsTodoFilter: 'open' | 'blocked' | 'done' | 'all';
  wsTodoSort: TodoSortMode;
  wsTodoSearch: string;
  onQuickTodoChange: (v: string) => void;
  onAppendAttachments: (added: TodoAttachment[]) => void;
  onRemoveAttachment: (blobFile: string) => void;
  onQuickTodoErr: (err: string | null) => void;
  onAddTodo: () => void;
  onFilterChange: (f: 'open' | 'blocked' | 'done' | 'all') => void;
  onSortChange: (s: TodoSortMode) => void;
  onSearchChange: (q: string) => void;
  onClearBlockers: () => void;
  onToggleTodoStatus: (t: Todo) => void;
  onToggleExpand: (id: string) => void;
  onViewTodo: (t: Todo) => void;
  onEditTodo: (t: Todo) => void;
  onDeleteTodo: (t: Todo) => void;
  onOpenWorkstream: (slug: string) => void;
}

export function WorkstreamTodosCard(p: WorkstreamTodosCardProps) {
  const todoPct = p.todos.length > 0 ? Math.round((p.doneCount / p.todos.length) * 100) : 0;
  const mountedRef = useRef(true);
  const wsIdRef = useRef(p.detail.id);
  wsIdRef.current = p.detail.id;

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const captureUploadGuard = () => {
    const originWsId = p.detail.id;
    return () => !mountedRef.current || wsIdRef.current !== originWsId;
  };

  return (
    <section className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4 lg:col-span-5">
      <div className="flex items-center justify-between gap-2">
        <h2 className="flex items-center gap-1.5 text-xs font-semibold uppercase tracking-wider text-[var(--ink-secondary)]">
          <ListChecks className="h-3.5 w-3.5 text-amber-500" /> Todos & Blockers
        </h2>
        <span className="text-[11px] text-[var(--ink-muted)]">
          {p.doneCount}/{p.todos.length} done
          {p.hasSubWorkstreams && p.openCount > 0 && (
            <>
              {' · '}
              {p.openClaimedCount} claimed
              {' · '}
              {p.openCount - p.openClaimedCount} unassigned
            </>
          )}
        </span>
      </div>

      {p.todos.length > 0 && (
        <div className="mt-2 h-1.5 w-full overflow-hidden rounded-full bg-[var(--bg-subtle)]">
          <div className="h-full rounded-full bg-emerald-500 transition-all" style={{ width: `${todoPct}%` }} />
        </div>
      )}

      <WorkstreamBlockersBanner detail={p.detail} onClearBlockers={p.onClearBlockers} />

      <div className="mt-2.5 space-y-1.5">
        <div className="flex gap-1.5">
          <input
            value={p.quickTodo}
            onChange={(e) => p.onQuickTodoChange(e.target.value)}
            onPaste={(e) =>
              void handlePasteTodoImages(e, p.onAppendAttachments, p.onQuickTodoErr, {
                isCancelled: captureUploadGuard(),
              })
            }
            placeholder="Add todo for this workstream…"
            className="flex-1 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1 text-xs"
          />
          <TodoImageUploadButton
            compact
            inputAriaLabel="Upload workstream todo image"
            captureIsCancelled={captureUploadGuard}
            onUploaded={p.onAppendAttachments}
            onError={p.onQuickTodoErr}
          />
          <button
            onClick={p.onAddTodo}
            className="rounded-lg bg-[var(--ink-primary)] px-2.5 py-1 text-xs font-medium text-[var(--bg-surface)]"
          >
            Add
          </button>
        </div>
        <TodoPendingAttachments
          attachments={p.quickTodoAttachments}
          error={p.quickTodoErr}
          onRemove={p.onRemoveAttachment}
        />
      </div>

      <WorkstreamTodosFilters
        wsTodoSearch={p.wsTodoSearch}
        wsTodoFilter={p.wsTodoFilter}
        wsTodoSort={p.wsTodoSort}
        onSearchChange={p.onSearchChange}
        onFilterChange={p.onFilterChange}
        onSortChange={p.onSortChange}
      />

      <div className="mt-2.5 max-h-56 space-y-1.5 overflow-y-auto pr-0.5">
        {p.visibleTodos.map((t) => (
          <WorkstreamTodoRow
            key={t.id}
            todo={t}
            expanded={Boolean(p.expandedIds[`todo:${t.id}`])}
            handlers={p.todoHandlersById.get(t.id) ?? []}
            hasSubWorkstreams={p.hasSubWorkstreams}
            onToggleStatus={p.onToggleTodoStatus}
            onToggleExpand={p.onToggleExpand}
            onViewTodo={p.onViewTodo}
            onEditTodo={p.onEditTodo}
            onDeleteTodo={p.onDeleteTodo}
            onOpenWorkstream={p.onOpenWorkstream}
          />
        ))}
        {p.visibleTodos.length === 0 && (
          <p className="text-xs text-[var(--ink-muted)]">
            {p.todos.length === 0 ? 'No todos linked yet.' : 'No todos in this filter.'}
          </p>
        )}
      </div>
    </section>
  );
}
