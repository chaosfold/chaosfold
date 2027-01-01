import {
  AlertTriangle,
  ArrowUpRight,
  Clock,
  FileText,
  Pencil,
  Tag,
  X,
} from 'lucide-react';
import { formatUpdatedMeta } from '../../lib/api';
import { todoPriorityBadgeClass } from '../../lib/todoSort';
import {
  readinessBadgeMeta,
  type TodoHandlerWorkstream,
} from '../../lib/workstreamDag';
import type { Todo } from '../../types';
import { MarkdownView } from '../MarkdownView';
import { HighlightedText } from '../markdown/HighlightedText';
import { TodoAttachmentGallery } from '../TodoAttachments';
import {
  summarizeTodoDescription,
  todoStatusBadgeClass,
  type TodoModalMode,
} from './todoSummary';

interface TodoDescriptionPreviewProps {
  todo: Todo;
  onOpenDoc: (todo: Todo) => void;
}

export function TodoDescriptionPreview({
  todo,
  onOpenDoc,
}: TodoDescriptionPreviewProps) {
  const summary = summarizeTodoDescription(todo.description);
  return (
    <div className="mt-1.5 rounded-md border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2.5 py-2 text-[11px] leading-relaxed text-[var(--ink-secondary)]">
      {summary.text && <p className="line-clamp-3 break-words">{summary.text}</p>}
      <div className="mt-1.5 flex items-center justify-between gap-2 border-t border-[var(--border-hairline)]/60 pt-1.5">
        <span className="text-[10px] text-[var(--ink-muted)]">
          {summary.truncated ? 'Summary preview' : 'Markdown details'}
        </span>
        <button
          type="button"
          onClick={() => onOpenDoc(todo)}
          aria-label={`View markdown document for ${todo.title}`}
          className="inline-flex items-center gap-1 font-medium text-indigo-600 hover:text-indigo-500 hover:underline dark:text-indigo-400 dark:hover:text-indigo-300"
        >
          <FileText className="h-3 w-3 shrink-0" />
          <span>View Markdown Doc</span>
          <ArrowUpRight className="h-3 w-3 shrink-0" />
        </button>
      </div>
    </div>
  );
}

interface TodoWorkstreamBadgesProps {
  handlers: TodoHandlerWorkstream[];
  unassignedLabel?: string | null;
  unassignedTitle?: string;
  onOpenWorkstream: (slug: string) => void;
}

export function TodoWorkstreamBadges({
  handlers,
  unassignedLabel,
  unassignedTitle,
  onOpenWorkstream,
}: TodoWorkstreamBadgesProps) {
  if (handlers.length > 0) {
    return (
      <>
        {handlers.map((h) => {
          const meta = readinessBadgeMeta(h.readiness);
          return (
            <button
              key={h.id}
              type="button"
              onClick={() => onOpenWorkstream(h.slug)}
              aria-label={`Open handling workstream ${h.slug}`}
              title={`${meta.label} workstream: ${h.title}`}
              className={`font-mono-code inline-flex max-w-[230px] items-center gap-1 rounded px-1.5 py-0.5 text-[10px] font-medium transition hover:opacity-85 ${meta.pillCls}`}
            >
              {h.readiness === 'running' && (
                <span className="h-1.5 w-1.5 shrink-0 rounded-full bg-current" />
              )}
              <span className="shrink-0 font-sans font-semibold">{meta.label}:</span>
              <span className="truncate">{h.slug}</span>
            </button>
          );
        })}
      </>
    );
  }
  if (unassignedLabel) {
    return (
      <span
        title={unassignedTitle}
        className="inline-flex items-center gap-1 rounded border border-dashed border-amber-500/50 bg-amber-500/10 px-1.5 py-0.5 text-[10px] font-medium text-amber-800 dark:text-amber-300"
      >
        {unassignedLabel}
      </span>
    );
  }
  return null;
}

export function TodoModalHeader({
  todo,
  isEdit,
  displayPriority,
  copiedId,
  copyErr,
  workstreamSlug,
  handlers,
  unassignedLabel,
  unassignedTitle,
  highlightQuery = null,
  onCopyId,
  onModeChange,
  onClose,
  onOpenWorkstream,
}: {
  todo: Todo;
  isEdit: boolean;
  displayPriority: number;
  copiedId: boolean;
  copyErr?: string | null;
  workstreamSlug?: string;
  handlers: TodoHandlerWorkstream[];
  unassignedLabel?: string | null;
  unassignedTitle?: string;
  highlightQuery?: string | null;
  onCopyId: () => void;
  onModeChange?: (mode: TodoModalMode) => void;
  onClose: () => void;
  onOpenWorkstream?: (slug: string) => void;
}) {
  const updated = formatUpdatedMeta(todo.updated_at);
  return (
    <div className="flex items-start justify-between gap-3 border-b border-[var(--border-hairline)] bg-[var(--bg-subtle)]/50 px-5 py-3.5">
      <div className="min-w-0 flex-1">
        <div className="flex flex-wrap items-center gap-1.5 text-[11px]">
          {isEdit && (
            <span className="rounded bg-indigo-500/15 px-2 py-0.5 font-semibold text-indigo-700 dark:text-indigo-300">
              Editing
            </span>
          )}
          <span
            className={`rounded px-1.5 py-0.5 font-semibold ${todoPriorityBadgeClass(
              displayPriority
            )}`}
          >
            P{displayPriority}
          </span>
          <span
            className={`rounded px-2 py-0.5 font-medium ${todoStatusBadgeClass(todo.status)}`}
          >
            {todo.status}
          </span>
          <button
            type="button"
            aria-label={`Copy modal todo ID ${todo.id}`}
            onClick={onCopyId}
            className="font-mono-code rounded bg-[var(--bg-subtle)] px-1.5 py-0.5 text-[10px] text-[var(--ink-muted)] hover:text-indigo-600"
          >
            {copiedId ? `${todo.id} · copied` : todo.id}
          </button>
          {copyErr && (
            <span role="alert" className="text-[10px] text-rose-600 dark:text-rose-400">
              {copyErr}
            </span>
          )}
          {workstreamSlug && onOpenWorkstream && (
            <button
              type="button"
              onClick={() => {
                onClose();
                onOpenWorkstream(workstreamSlug);
              }}
              className="font-mono-code inline-flex items-center gap-0.5 rounded bg-indigo-500/10 px-1.5 py-0.5 text-[10px] font-medium text-indigo-600 hover:bg-indigo-500/20 dark:text-indigo-300"
            >
              {workstreamSlug}
              <ArrowUpRight className="h-2.5 w-2.5" />
            </button>
          )}
          {onOpenWorkstream && (
            <TodoWorkstreamBadges
              handlers={handlers}
              unassignedLabel={unassignedLabel}
              unassignedTitle={unassignedTitle}
              onOpenWorkstream={(slug) => {
                onClose();
                onOpenWorkstream(slug);
              }}
            />
          )}
          <span
            title={updated.full}
            className="inline-flex items-center gap-1 text-[10px] text-[var(--ink-muted)]"
          >
            <Clock className="h-3 w-3 shrink-0" />
            {updated.short}
          </span>
        </div>

        {!isEdit && (
          <h2 className="mt-2 break-words text-base font-semibold leading-snug text-[var(--ink-primary)]">
            <HighlightedText text={todo.title} highlightQuery={highlightQuery} />
          </h2>
        )}
      </div>

      <div className="flex shrink-0 items-center gap-1.5">
        {!isEdit && onModeChange && (
          <button
            type="button"
            aria-label="Edit todo from document modal"
            onClick={() => onModeChange('edit')}
            className="inline-flex items-center gap-1 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2.5 py-1.5 text-xs font-medium text-[var(--ink-secondary)] hover:border-indigo-500/40 hover:text-indigo-600"
          >
            <Pencil className="h-3.5 w-3.5" />
            Edit
          </button>
        )}
        <button
          type="button"
          aria-label="Close todo document"
          onClick={onClose}
          className="rounded-lg p-1.5 text-[var(--ink-muted)] hover:bg-[var(--bg-subtle)] hover:text-[var(--ink-primary)]"
        >
          <X className="h-4 w-4" />
        </button>
      </div>
    </div>
  );
}

export function TodoModalViewBody({
  todo,
  highlightQuery = null,
  onClearHighlight,
}: {
  todo: Todo;
  highlightQuery?: string | null;
  onClearHighlight?: () => void;
}) {
  const trimmedHighlight = highlightQuery?.trim() ?? '';
  return (
    <div className="min-h-0 flex-1 overflow-y-auto px-5 py-4">
      {todo.blocker_reason && (
        <div className="mb-4 flex items-start gap-2 rounded-lg border border-rose-500/30 bg-rose-500/10 px-3 py-2 text-xs text-rose-700 dark:text-rose-300">
          <AlertTriangle className="mt-0.5 h-3.5 w-3.5 shrink-0" />
          <span>
            <HighlightedText text={todo.blocker_reason} highlightQuery={highlightQuery} />
          </span>
        </div>
      )}

      {todo.description.trim() ? (
        <MarkdownView
          content={todo.description}
          highlightQuery={highlightQuery}
          highlightDocId={`todo:${todo.id}`}
          onClearHighlight={onClearHighlight}
        />
      ) : (
        <div className="space-y-2">
          {trimmedHighlight && onClearHighlight && (
            <div className="flex items-center justify-between gap-2 rounded-lg border border-amber-500/35 bg-amber-500/10 px-3 py-1.5 text-xs text-amber-900 dark:text-amber-200">
              <span>
                Highlighting <code className="font-mono-code font-semibold">{trimmedHighlight}</code>
              </span>
              <button
                type="button"
                onClick={onClearHighlight}
                aria-label="Clear search highlight"
                className="rounded px-1.5 py-0.5 text-[11px] font-medium hover:bg-black/10 dark:hover:bg-white/10"
              >
                Clear
              </button>
            </div>
          )}
          <p className="text-xs italic text-[var(--ink-muted)]">
            No Markdown description recorded for this todo.
          </p>
        </div>
      )}

      <TodoAttachmentGallery attachments={todo.attachments} />

      {todo.tags.length > 0 && (
        <div className="mt-4 flex flex-wrap items-center gap-1.5 border-t border-[var(--border-hairline)] pt-3">
          <Tag className="h-3 w-3 text-[var(--ink-muted)]" />
          {todo.tags.map((tag) => (
            <span
              key={tag}
              className="rounded-full bg-[var(--bg-subtle)] px-2 py-0.5 text-[10px] font-medium text-[var(--ink-secondary)]"
            >
              #{tag}
            </span>
          ))}
        </div>
      )}
    </div>
  );
}
