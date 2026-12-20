import { useEffect, useRef, useState } from 'react';
import {
  AlertTriangle,
  ArrowUpRight,
  Clock,
  Columns2,
  Eye,
  FileText,
  Pencil,
  Save,
  Tag,
  X,
} from 'lucide-react';
import { ApiError, formatUpdatedMeta } from '../lib/api';
import { copyTextToClipboard } from '../lib/searchSuggestions';
import { todoPriorityBadgeClass } from '../lib/todoSort';
import {
  readinessBadgeMeta,
  type TodoHandlerWorkstream,
} from '../lib/workstreamDag';
import type { Todo, TodoAttachment } from '../types';
import { MarkdownView } from './MarkdownView';
import {
  handlePasteTodoImages,
  TodoAttachmentGallery,
  TodoImageUploadButton,
  TodoPendingAttachments,
} from './TodoAttachments';

export interface TodoSummaryResult {
  text: string;
  truncated: boolean;
}

export type TodoModalMode = 'view' | 'edit';
export type TodoEditorPane = 'write' | 'split' | 'preview';

export interface TodoEditPayload {
  title: string;
  description: string;
  priority: number;
  attachments: TodoAttachment[];
  expected_revision: string;
}

/**
 * Collapses a potentially long Markdown todo description into a compact plain-text
 * summary suitable for narrow inline todo cards.
 */
export function summarizeTodoDescription(
  raw: string,
  maxChars = 140
): TodoSummaryResult {
  const plain = raw
    .replace(/```[^\n]*\n?/g, ' ')
    .replace(/!\[([^\]]*)\]\([^)]*\)/g, '$1')
    .replace(/\[([^\]]+)\]\([^)]*\)/g, '$1')
    .replace(/^\s{0,3}#{1,6}\s+/gm, '')
    .replace(/^\s*>\s?/gm, '')
    .replace(/^\s*[-*+]\s+/gm, '')
    .replace(/^\s*\d+\.\s+/gm, '')
    .replace(/[*_`~]/g, '')
    .replace(/\s+/g, ' ')
    .trim();

  const chars = Array.from(plain);
  if (chars.length <= maxChars) {
    return { text: plain, truncated: false };
  }
  return {
    text: `${chars.slice(0, maxChars).join('').trimEnd()}…`,
    truncated: true,
  };
}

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

interface TodoDetailModalProps {
  todo: Todo | null;
  mode?: TodoModalMode;
  workstreamSlug?: string;
  handlers?: TodoHandlerWorkstream[];
  unassignedLabel?: string | null;
  unassignedTitle?: string;
  onModeChange?: (mode: TodoModalMode) => void;
  onClose: () => void;
  onSave?: (todo: Todo, payload: TodoEditPayload) => Promise<void> | void;
  onConflictReload?: () => Promise<void> | void;
  onOpenWorkstream?: (slug: string) => void;
}

function todoStatusBadgeClass(status: string): string {
  if (status === 'done') {
    return 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-300';
  }
  if (status === 'blocked') {
    return 'bg-rose-500/15 text-rose-700 dark:text-rose-300';
  }
  if (status === 'in_progress') {
    return 'bg-amber-500/15 text-amber-700 dark:text-amber-300';
  }
  return 'bg-[var(--bg-subtle)] text-[var(--ink-secondary)]';
}

export function TodoDetailModal({
  todo,
  mode = 'view',
  workstreamSlug,
  handlers = [],
  unassignedLabel,
  unassignedTitle,
  onModeChange,
  onClose,
  onSave,
  onConflictReload,
  onOpenWorkstream,
}: TodoDetailModalProps) {
  const [copiedId, setCopiedId] = useState(false);
  const [draftTitle, setDraftTitle] = useState('');
  const [draftDesc, setDraftDesc] = useState('');
  const [draftPrio, setDraftPrio] = useState(2);
  const [draftAttachments, setDraftAttachments] = useState<TodoAttachment[]>([]);
  const [draftBaseRevision, setDraftBaseRevision] = useState('');
  const [saveConflict, setSaveConflict] = useState<string | null>(null);
  const [editErr, setEditErr] = useState<string | null>(null);
  const [editorPane, setEditorPane] = useState<TodoEditorPane>('split');
  const [saving, setSaving] = useState(false);
  const initializedEditIdRef = useRef<string | null>(null);

  const isEdit = mode === 'edit';

  const syncDraftFromTodo = (source: Todo) => {
    setDraftTitle(source.title);
    setDraftDesc(source.description);
    setDraftPrio(source.priority);
    setDraftAttachments(source.attachments ?? []);
    setDraftBaseRevision(source.revision);
    setSaveConflict(null);
    setEditErr(null);
  };

  useEffect(() => {
    setCopiedId(false);
  }, [todo?.id]);

  // Seed draft ONLY when entering edit mode for a todo ID so background SSE
  // refreshes of `todo` never overwrite the user's unsaved edits or pane mode.
  useEffect(() => {
    if (!todo || !isEdit) {
      initializedEditIdRef.current = null;
      setSaveConflict(null);
      return;
    }
    if (initializedEditIdRef.current !== todo.id) {
      initializedEditIdRef.current = todo.id;
      syncDraftFromTodo(todo);
      setEditorPane('split');
    }
  }, [todo, isEdit]);

  useEffect(() => {
    if (!todo) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        onClose();
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [todo, onClose]);

  if (!todo) return null;

  const updated = formatUpdatedMeta(todo.updated_at);

  const appendDraftAttachments = (added: TodoAttachment[]) => {
    setDraftAttachments((prev) => {
      const seen = new Set(prev.map((a) => a.blob_file));
      return [...prev, ...added.filter((a) => !seen.has(a.blob_file))];
    });
  };

  const handleSave = async (forceOverwrite = false) => {
    const cleanTitle = draftTitle.trim();
    if (!cleanTitle || !onSave) return;
    setSaving(true);
    setSaveConflict(null);
    setEditErr(null);
    try {
      await onSave(todo, {
        title: cleanTitle,
        description: draftDesc.trim(),
        priority: draftPrio,
        attachments: draftAttachments,
        expected_revision: forceOverwrite ? todo.revision : draftBaseRevision,
      });
    } catch (err) {
      if (err instanceof ApiError && err.status === 409) {
        setSaveConflict(
          'Updated remotely while you were editing (409 Conflict). Reload latest or overwrite with your draft.'
        );
        void onConflictReload?.();
      } else {
        setEditErr(err instanceof Error ? err.message : 'Failed to save todo');
      }
    } finally {
      setSaving(false);
    }
  };

  const handleShortcutKeyDown = (e: React.KeyboardEvent) => {
    if ((e.metaKey || e.ctrlKey) && e.key === 'Enter') {
      e.preventDefault();
      void handleSave();
    }
  };

  const renderDescriptionTextarea = (extraClass: string) => (
    <textarea
      aria-label="Edit todo description"
      value={draftDesc}
      onChange={(e) => setDraftDesc(e.target.value)}
      onKeyDown={handleShortcutKeyDown}
      onPaste={(e) => void handlePasteTodoImages(e, appendDraftAttachments, setEditErr)}
      placeholder="Write detailed Markdown notes, checklists, code blocks, or Mermaid diagrams…"
      className={`font-mono-code w-full resize-none bg-[var(--bg-surface)] text-xs leading-relaxed text-[var(--ink-primary)] focus:outline-none ${extraClass}`}
    />
  );

  const renderMarkdownPreview = (content: string) =>
    content.trim() ? (
      <MarkdownView content={content} />
    ) : (
      <p className="text-xs italic text-[var(--ink-muted)]">
        Start typing Markdown to preview headings, tables, code blocks, Mermaid diagrams, and KaTeX math…
      </p>
    );

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-label={isEdit ? `Edit todo: ${todo.title}` : `Todo document: ${todo.title}`}
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/50 p-4 backdrop-blur-[2px]"
      onClick={() => {
        if (!isEdit) onClose();
      }}
    >
      <div
        className={`flex w-full flex-col overflow-hidden rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] shadow-2xl ${
          isEdit ? 'h-[84vh] max-w-5xl' : 'max-h-[85vh] max-w-3xl'
        }`}
        onClick={(e) => e.stopPropagation()}
      >
        {/* Header */}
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
                  isEdit ? draftPrio : todo.priority
                )}`}
              >
                P{isEdit ? draftPrio : todo.priority}
              </span>
              <span
                className={`rounded px-2 py-0.5 font-medium ${todoStatusBadgeClass(todo.status)}`}
              >
                {todo.status}
              </span>
              <button
                type="button"
                aria-label={`Copy modal todo ID ${todo.id}`}
                onClick={() => {
                  copyTextToClipboard(todo.id);
                  setCopiedId(true);
                }}
                className="font-mono-code rounded bg-[var(--bg-subtle)] px-1.5 py-0.5 text-[10px] text-[var(--ink-muted)] hover:text-indigo-600"
              >
                {copiedId ? `${todo.id} · copied` : todo.id}
              </button>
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
                Updated {updated.full}
              </span>
            </div>

            {!isEdit && (
              <h2 className="mt-2 break-words text-base font-semibold leading-snug text-[var(--ink-primary)]">
                {todo.title}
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

        {isEdit ? (
          <>
            {/* Edit Title + Priority + Attachment + View-Mode Bar */}
            <div className="space-y-2.5 border-b border-[var(--border-hairline)] bg-[var(--bg-canvas)]/50 px-5 py-3">
              <div className="flex flex-wrap items-center gap-2">
                <input
                  aria-label="Edit todo title"
                  value={draftTitle}
                  onChange={(e) => setDraftTitle(e.target.value)}
                  onKeyDown={handleShortcutKeyDown}
                  onPaste={(e) =>
                    void handlePasteTodoImages(e, appendDraftAttachments, setEditErr)
                  }
                  placeholder="Todo title…"
                  className="min-w-[220px] flex-1 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-3 py-2 text-sm font-medium text-[var(--ink-primary)] focus:border-indigo-500 focus:outline-none"
                />
                <select
                  aria-label="Edit todo priority"
                  value={draftPrio}
                  onChange={(e) => setDraftPrio(Number(e.target.value))}
                  className="rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2.5 py-2 text-xs text-[var(--ink-primary)]"
                >
                  <option value={0}>P0 Critical</option>
                  <option value={1}>P1 Urgent</option>
                  <option value={2}>P2 Normal</option>
                  <option value={3}>P3 Low</option>
                </select>
                <TodoImageUploadButton
                  compact
                  inputAriaLabel="Upload edited todo image"
                  onUploaded={appendDraftAttachments}
                  onError={setEditErr}
                />
              </div>

              <div className="flex flex-wrap items-center justify-between gap-2">
                <div
                  role="group"
                  aria-label="Todo editor view mode"
                  className="inline-flex rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-0.5 text-[11px]"
                >
                  {(
                    [
                      ['write', 'Write', Pencil],
                      ['split', 'Split', Columns2],
                      ['preview', 'Preview', Eye],
                    ] as const
                  ).map(([paneKey, label, Icon]) => (
                    <button
                      key={paneKey}
                      type="button"
                      aria-pressed={editorPane === paneKey}
                      onClick={() => setEditorPane(paneKey)}
                      className={`inline-flex items-center gap-1 rounded-md px-2.5 py-1 font-medium transition ${
                        editorPane === paneKey
                          ? 'bg-indigo-600 text-white shadow-xs'
                          : 'text-[var(--ink-secondary)] hover:text-[var(--ink-primary)]'
                      }`}
                    >
                      <Icon className="h-3 w-3" />
                      {label}
                    </button>
                  ))}
                </div>
                <span className="text-[10px] text-[var(--ink-muted)]">
                  {draftDesc.length} chars · Markdown, Mermaid &amp; KaTeX supported
                </span>
              </div>
            </div>

            {saveConflict && (
              <div
                role="alert"
                className="flex flex-wrap items-center justify-between gap-2 border-b border-amber-500/35 bg-amber-500/10 px-5 py-2.5 text-xs text-amber-900 dark:text-amber-200"
              >
                <div className="flex items-center gap-2">
                  <AlertTriangle className="h-4 w-4 shrink-0 text-amber-600 dark:text-amber-400" />
                  <span>{saveConflict}</span>
                </div>
                <div className="flex items-center gap-1.5">
                  <button
                    type="button"
                    onClick={() => syncDraftFromTodo(todo)}
                    className="rounded-md border border-amber-500/40 bg-[var(--bg-surface)] px-2.5 py-1 text-[11px] font-medium text-amber-900 hover:bg-amber-500/15 dark:text-amber-200"
                  >
                    Reload Latest
                  </button>
                  <button
                    type="button"
                    disabled={saving}
                    onClick={() => void handleSave(true)}
                    className="rounded-md bg-amber-600 px-2.5 py-1 text-[11px] font-semibold text-white hover:bg-amber-500 disabled:opacity-50"
                  >
                    Overwrite with My Draft
                  </button>
                </div>
              </div>
            )}

            {/* Spacious Editor / Live Preview Body */}
            <div className="min-h-0 flex-1 overflow-hidden">
              {editorPane === 'write' && renderDescriptionTextarea('h-full px-5 py-4')}

              {editorPane === 'split' && (
                <div className="grid h-full grid-cols-1 divide-y divide-[var(--border-hairline)] md:grid-cols-2 md:divide-x md:divide-y-0">
                  <div className="flex min-h-0 flex-col">
                    <div className="border-b border-[var(--border-hairline)]/70 bg-[var(--bg-subtle)]/35 px-4 py-1.5 text-[10px] font-semibold uppercase tracking-wider text-[var(--ink-muted)]">
                      Markdown Source
                    </div>
                    {renderDescriptionTextarea('min-h-0 flex-1 px-4 py-3')}
                  </div>
                  <div className="flex min-h-0 flex-col bg-[var(--bg-canvas)]/30">
                    <div className="border-b border-[var(--border-hairline)]/70 bg-[var(--bg-subtle)]/35 px-4 py-1.5 text-[10px] font-semibold uppercase tracking-wider text-[var(--ink-muted)]">
                      Live Preview
                    </div>
                    <div className="min-h-0 flex-1 overflow-y-auto px-5 py-4">
                      {renderMarkdownPreview(draftDesc)}
                    </div>
                  </div>
                </div>
              )}

              {editorPane === 'preview' && (
                <div className="h-full overflow-y-auto px-6 py-5">
                  {renderMarkdownPreview(draftDesc)}
                  <TodoAttachmentGallery attachments={draftAttachments} />
                </div>
              )}
            </div>

            {/* Pending Attachments + Save/Cancel Footer */}
            {(draftAttachments.length > 0 || editErr) && (
              <div className="border-t border-[var(--border-hairline)] bg-[var(--bg-canvas)]/40 px-5 py-2">
                <TodoPendingAttachments
                  attachments={draftAttachments}
                  error={editErr}
                  onRemove={(bf) =>
                    setDraftAttachments((prev) => prev.filter((a) => a.blob_file !== bf))
                  }
                />
              </div>
            )}

            <div className="flex flex-wrap items-center justify-between gap-2 border-t border-[var(--border-hairline)] bg-[var(--bg-subtle)]/40 px-5 py-3">
              <span className="text-[11px] text-[var(--ink-muted)]">
                Tip: press <kbd className="rounded border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-1 py-0.5 font-mono-code text-[10px]">⌘/Ctrl+Enter</kbd> to save · <kbd className="rounded border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-1 py-0.5 font-mono-code text-[10px]">Esc</kbd> to cancel
              </span>
              <div className="flex items-center gap-2">
                <button
                  type="button"
                  onClick={onClose}
                  className="rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-3.5 py-1.5 text-xs font-medium text-[var(--ink-secondary)] hover:border-indigo-400"
                >
                  Cancel
                </button>
                <button
                  type="button"
                  aria-label="Save todo changes"
                  disabled={saving}
                  onClick={() => void handleSave()}
                  className="inline-flex items-center gap-1.5 rounded-lg bg-indigo-600 px-4 py-1.5 text-xs font-medium text-white shadow-xs hover:bg-indigo-500 disabled:opacity-50"
                >
                  <Save className="h-3.5 w-3.5" />
                  Save
                </button>
              </div>
            </div>
          </>
        ) : (
          <div className="min-h-0 flex-1 overflow-y-auto px-5 py-4">
            {todo.blocker_reason && (
              <div className="mb-4 flex items-start gap-2 rounded-lg border border-rose-500/30 bg-rose-500/10 px-3 py-2 text-xs text-rose-700 dark:text-rose-300">
                <AlertTriangle className="mt-0.5 h-3.5 w-3.5 shrink-0" />
                <span>{todo.blocker_reason}</span>
              </div>
            )}

            {todo.description.trim() ? (
              <MarkdownView content={todo.description} />
            ) : (
              <p className="text-xs italic text-[var(--ink-muted)]">
                No Markdown description recorded for this todo.
              </p>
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
        )}
      </div>
    </div>
  );
}
