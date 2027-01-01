import {
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  Circle,
  Clock,
  Trash2,
} from 'lucide-react';
import { formatUpdatedMeta } from '../../lib/api';
import { todoPriorityBadgeClass } from '../../lib/todoSort';
import {
  resolveTodoUnassignedInfo,
  type TodoHandlerWorkstream,
} from '../../lib/workstreamDag';
import type { Todo, WorkstreamSummary } from '../../types';
import { TodoAttachmentGallery } from '../TodoAttachments';
import { TodoDescriptionPreview, TodoWorkstreamBadges } from '../TodoDetailModal';

const PRIORITY_LEVELS = [0, 1, 2, 3] as const;

function TodoCardMetaRow({
  todo,
  linkedWs,
  handlers,
  busy,
  onChangePriority,
  onOpenWorkstream,
}: {
  todo: Todo;
  linkedWs: WorkstreamSummary | undefined;
  handlers: TodoHandlerWorkstream[];
  busy: boolean;
  onChangePriority: (todo: Todo, priority: number) => void;
  onOpenWorkstream: (slug: string, mode?: 'overview' | 'canvas' | 'refs') => void;
}) {
  const unassigned = resolveTodoUnassignedInfo(
    todo.status,
    handlers.length,
    linkedWs ? { hasChildren: (linkedWs.child_workstreams_count ?? 0) > 0 } : null
  );
  const updated = formatUpdatedMeta(todo.updated_at);
  const hasCustomPriority = !PRIORITY_LEVELS.includes(todo.priority as (typeof PRIORITY_LEVELS)[number]);

  return (
    <div className="mt-1 flex flex-wrap items-center gap-1.5 text-[10px]">
      <select
        aria-label={`Priority for ${todo.title}`}
        title="Change todo priority"
        value={String(todo.priority)}
        disabled={busy}
        onChange={(e) => {
          const next = Number(e.target.value);
          if (Number.isInteger(next) && next !== todo.priority) {
            onChangePriority(todo, next);
          }
        }}
        className={`cursor-pointer rounded px-1.5 py-0.5 font-semibold disabled:cursor-not-allowed disabled:opacity-50 ${todoPriorityBadgeClass(todo.priority)}`}
      >
        {PRIORITY_LEVELS.map((p) => (
          <option key={p} value={String(p)}>
            P{p}
          </option>
        ))}
        {hasCustomPriority && <option value={String(todo.priority)}>P{todo.priority}</option>}
      </select>
      <span
        className={`rounded px-1.5 py-0.5 font-medium ${
          todo.status === 'blocked'
            ? 'bg-rose-500/15 text-rose-700 dark:text-rose-300'
            : todo.status === 'in_progress'
              ? 'bg-amber-500/15 text-amber-700 dark:text-amber-300'
              : 'bg-[var(--bg-subtle)] text-[var(--ink-secondary)]'
        }`}
      >
        {todo.status}
      </span>
      {linkedWs && (
        <button
          type="button"
          onClick={() => onOpenWorkstream(linkedWs.slug, 'overview')}
          className="font-mono-code rounded bg-[var(--bg-subtle)] px-1.5 py-0.5 text-[var(--ink-secondary)] hover:text-indigo-600"
        >
          {linkedWs.slug}
        </button>
      )}
      <TodoWorkstreamBadges
        handlers={handlers}
        unassignedLabel={unassigned?.label}
        unassignedTitle={unassigned?.title}
        onOpenWorkstream={(slug) => onOpenWorkstream(slug, 'overview')}
      />
      <span className="text-[var(--ink-muted)]">{todo.source}</span>
      <span
        title={updated.full}
        className="inline-flex items-center gap-1 text-[var(--ink-muted)]"
      >
        <Clock className="h-3 w-3" />
        {updated.short}
      </span>
    </div>
  );
}

export function TodoCard({
  todo,
  linkedWs,
  handlers,
  expanded,
  busy = false,
  onCycle,
  onChangePriority,
  onToggleExpand,
  onOpenDoc,
  onDelete,
  onOpenWorkstream,
}: {
  todo: Todo;
  linkedWs: WorkstreamSummary | undefined;
  handlers: TodoHandlerWorkstream[];
  expanded: boolean;
  busy?: boolean;
  onCycle: (todo: Todo) => void;
  onChangePriority: (todo: Todo, priority: number) => void;
  onToggleExpand: (todoId: string) => void;
  onOpenDoc: (todo: Todo) => void;
  onDelete: (todo: Todo) => void;
  onOpenWorkstream: (slug: string, mode?: 'overview' | 'canvas' | 'refs') => void;
}) {
  const done = todo.status === 'done';

  return (
    <div
      className={`rounded-xl border border-[var(--border-hairline)] px-3 py-2.5 text-xs transition ${
        done ? 'bg-[var(--bg-canvas)]/30 opacity-55' : 'bg-[var(--bg-canvas)]/70'
      }`}
    >
      <div className="flex items-start gap-2.5">
        <button
          type="button"
          disabled={busy}
          onClick={() => onCycle(todo)}
          title={`Status: ${todo.status} (click to advance)`}
          className="mt-0.5 text-[var(--ink-muted)] hover:text-emerald-600 disabled:cursor-not-allowed disabled:opacity-45"
        >
          {done ? (
            <CheckCircle2 className="h-4 w-4 text-emerald-500" />
          ) : (
            <Circle className="h-4 w-4" />
          )}
        </button>
        <div className="min-w-0 flex-1">
          {todo.description ? (
            <div>
              <button
                type="button"
                aria-expanded={expanded}
                onClick={() => onToggleExpand(todo.id)}
                className={`flex w-full items-start gap-1 text-left font-medium leading-snug ${
                  done ? 'line-through' : 'hover:text-indigo-600 dark:hover:text-indigo-400'
                }`}
              >
                <span className="line-clamp-2 flex-1">{todo.title}</span>
                {expanded ? (
                  <ChevronDown className="mt-0.5 h-3.5 w-3.5 shrink-0 text-[var(--ink-muted)]" />
                ) : (
                  <ChevronRight className="mt-0.5 h-3.5 w-3.5 shrink-0 text-[var(--ink-muted)]" />
                )}
              </button>
              {expanded && <TodoDescriptionPreview todo={todo} onOpenDoc={onOpenDoc} />}
            </div>
          ) : (
            <button
              type="button"
              onClick={() => onOpenDoc(todo)}
              title="Inspect todo details"
              className={`line-clamp-2 w-full text-left font-medium leading-snug ${
                done ? 'line-through' : 'hover:text-indigo-600 dark:hover:text-indigo-400'
              }`}
            >
              {todo.title}
            </button>
          )}
          {todo.blocker_reason && (
            <div className="mt-0.5 text-[11px] text-rose-600 dark:text-rose-400">
              {todo.blocker_reason}
            </div>
          )}
          <TodoAttachmentGallery attachments={todo.attachments} />
          <TodoCardMetaRow
            todo={todo}
            linkedWs={linkedWs}
            handlers={handlers}
            busy={busy}
            onChangePriority={onChangePriority}
            onOpenWorkstream={onOpenWorkstream}
          />
        </div>
        <div className="flex shrink-0 items-center gap-0.5">
          <button
            type="button"
            disabled={busy}
            aria-label={`Delete todo ${todo.title}`}
            onClick={() => onDelete(todo)}
            className="rounded p-1 text-[var(--ink-muted)] hover:bg-rose-500/10 hover:text-rose-600 disabled:cursor-not-allowed disabled:opacity-45"
            title="Delete todo"
          >
            <Trash2 className="h-3.5 w-3.5" />
          </button>
        </div>
      </div>
    </div>
  );
}
