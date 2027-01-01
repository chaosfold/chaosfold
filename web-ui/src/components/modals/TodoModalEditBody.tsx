import { useId } from 'react';
import type React from 'react';
import { AlertTriangle, Columns2, Eye, Pencil, Save } from 'lucide-react';
import type { Todo } from '../../types';
import { MarkdownView } from '../MarkdownView';
import {
  handlePasteTodoImages,
  TodoAttachmentGallery,
  TodoImageUploadButton,
  TodoPendingAttachments,
} from '../TodoAttachments';
import type { TodoDraftEditorState } from './useTodoDraftEditor';

const EDITOR_PANES = [
  ['write', 'Write', Pencil],
  ['split', 'Split', Columns2],
  ['preview', 'Preview', Eye],
] as const;

function dispatchEditorPaste(
  e: React.ClipboardEvent<HTMLElement>,
  editor: TodoDraftEditorState
) {
  const hasFiles = Array.from(e.clipboardData?.items ?? []).some(
    (item) => item.kind === 'file' && item.type.startsWith('image/')
  );
  const endUpload = hasFiles ? editor.beginUpload() : null;
  void handlePasteTodoImages(e, editor.appendDraftAttachments, editor.setEditErr, {
    isCancelled: editor.captureUploadGuard(),
  }).finally(() => {
    endUpload?.();
  });
}

function TodoModalEditToolbar({
  todoId,
  editor,
  onShortcutKeyDown,
}: {
  todoId: string;
  editor: TodoDraftEditorState;
  onShortcutKeyDown: (e: React.KeyboardEvent) => void;
}) {
  const titleHintId = useId();
  return (
    <div className="space-y-2.5 border-b border-[var(--border-hairline)] bg-[var(--bg-canvas)]/50 px-5 py-3">
      <div className="flex flex-wrap items-center gap-2">
        <input
          aria-label="Edit todo title"
          aria-invalid={!editor.canSave}
          aria-describedby={!editor.canSave ? titleHintId : undefined}
          disabled={editor.reloadingConflict}
          value={editor.draftTitle}
          onChange={(e) => editor.setDraftTitle(e.target.value)}
          onKeyDown={onShortcutKeyDown}
          onPaste={(e) => dispatchEditorPaste(e, editor)}
          placeholder="Todo title…"
          className="min-w-[220px] flex-1 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-3 py-2 text-sm font-medium text-[var(--ink-primary)] focus:border-indigo-500 focus:outline-none disabled:opacity-60"
        />
        <select
          aria-label="Edit todo priority"
          disabled={editor.reloadingConflict}
          value={editor.draftPrio}
          onChange={(e) => editor.setDraftPrio(Number(e.target.value))}
          className="rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2.5 py-2 text-xs text-[var(--ink-primary)] disabled:opacity-60"
        >
          <option value={0}>P0 Critical</option>
          <option value={1}>P1 Urgent</option>
          <option value={2}>P2 Normal</option>
          <option value={3}>P3 Low</option>
        </select>
        <TodoImageUploadButton
          key={todoId}
          compact
          inputAriaLabel="Upload edited todo image"
          captureIsCancelled={editor.captureUploadGuard}
          beginUpload={editor.beginUpload}
          onUploaded={editor.appendDraftAttachments}
          onError={editor.setEditErr}
        />
      </div>
      {!editor.canSave && (
        <p id={titleHintId} role="status" className="text-[11px] text-amber-700 dark:text-amber-300">
          Enter a title to save changes.
        </p>
      )}

      <div className="flex flex-wrap items-center justify-between gap-2">
        <div
          role="group"
          aria-label="Todo editor view mode"
          className="inline-flex rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-0.5 text-[11px]"
        >
          {EDITOR_PANES.map(([paneKey, label, Icon]) => (
            <button
              key={paneKey}
              type="button"
              aria-pressed={editor.editorPane === paneKey}
              onClick={() => editor.setEditorPane(paneKey)}
              className={`inline-flex items-center gap-1 rounded-md px-2.5 py-1 font-medium transition ${
                editor.editorPane === paneKey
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
          {editor.draftDesc.length} chars · Markdown, Mermaid &amp; KaTeX supported
        </span>
      </div>
    </div>
  );
}

function TodoModalConflictBanner({
  message,
  saving,
  reloadingConflict,
  canOverwrite,
  canSave,
  onReloadLatest,
  onOverwrite,
}: {
  message: string;
  saving: boolean;
  reloadingConflict: boolean;
  canOverwrite: boolean;
  canSave: boolean;
  onReloadLatest: () => void;
  onOverwrite: () => void;
}) {
  return (
    <div
      role="alert"
      className="flex flex-wrap items-center justify-between gap-2 border-b border-amber-500/35 bg-amber-500/10 px-5 py-2.5 text-xs text-amber-900 dark:text-amber-200"
    >
      <div className="flex items-center gap-2">
        <AlertTriangle className="h-4 w-4 shrink-0 text-amber-600 dark:text-amber-400" />
        <span>{message}</span>
      </div>
      <div className="flex items-center gap-1.5">
        <button
          type="button"
          disabled={reloadingConflict || saving}
          onClick={onReloadLatest}
          className="rounded-md border border-amber-500/40 bg-[var(--bg-surface)] px-2.5 py-1 text-[11px] font-medium text-amber-900 hover:bg-amber-500/15 disabled:cursor-not-allowed disabled:opacity-50 dark:text-amber-200"
        >
          {reloadingConflict ? 'Reloading…' : 'Reload Latest'}
        </button>
        <button
          type="button"
          disabled={saving || reloadingConflict || !canSave || !canOverwrite}
          onClick={onOverwrite}
          className="rounded-md bg-amber-600 px-2.5 py-1 text-[11px] font-semibold text-white hover:bg-amber-500 disabled:cursor-not-allowed disabled:opacity-50"
        >
          Overwrite with My Draft
        </button>
      </div>
    </div>
  );
}

function MarkdownPreviewPane({ content }: { content: string }) {
  return content.trim() ? (
    <MarkdownView content={content} />
  ) : (
    <p className="text-xs italic text-[var(--ink-muted)]">
      Start typing Markdown to preview headings, tables, code blocks, Mermaid diagrams, and KaTeX
      math…
    </p>
  );
}

function TodoMissingLiveBanner() {
  return (
    <div
      role="alert"
      className="flex items-center gap-2 border-b border-amber-500/35 bg-amber-500/10 px-5 py-2 text-xs text-amber-900 dark:text-amber-200"
    >
      <AlertTriangle className="h-4 w-4 shrink-0 text-amber-600 dark:text-amber-400" />
      <span>
        This todo is no longer visible in the current live list (it may have moved outside the
        loaded window or been deleted). Your unsaved draft is preserved.
      </span>
    </div>
  );
}

export function TodoModalEditBody({
  todo,
  editor,
  missingFromLiveList = false,
  onClose,
}: {
  todo: Todo;
  editor: TodoDraftEditorState;
  missingFromLiveList?: boolean;
  onClose: () => void;
}) {
  const handleShortcutKeyDown = (e: React.KeyboardEvent) => {
    if (e.nativeEvent.isComposing) return;
    if ((e.metaKey || e.ctrlKey) && e.key === 'Enter') {
      e.preventDefault();
      if (
        editor.saving ||
        editor.reloadingConflict ||
        editor.uploadingCount > 0 ||
        !editor.canSave ||
        editor.saveConflict
      ) {
        return;
      }
      void editor.handleSave();
    }
  };

  const renderTextarea = (extraClass: string) => (
    <textarea
      aria-label="Edit todo description"
      disabled={editor.reloadingConflict}
      value={editor.draftDesc}
      onChange={(e) => editor.setDraftDesc(e.target.value)}
      onKeyDown={handleShortcutKeyDown}
      onPaste={(e) => dispatchEditorPaste(e, editor)}
      placeholder="Write detailed Markdown notes, checklists, code blocks, or Mermaid diagrams…"
      className={`font-mono-code w-full resize-none bg-[var(--bg-surface)] text-xs leading-relaxed text-[var(--ink-primary)] focus:outline-none disabled:opacity-60 ${extraClass}`}
    />
  );

  return (
    <>
      <TodoModalEditToolbar todoId={todo.id} editor={editor} onShortcutKeyDown={handleShortcutKeyDown} />

      {missingFromLiveList && <TodoMissingLiveBanner />}

      {editor.saveConflict && (
        <TodoModalConflictBanner
          message={editor.saveConflict}
          saving={editor.saving || editor.uploadingCount > 0}
          reloadingConflict={editor.reloadingConflict}
          canOverwrite={editor.canOverwriteConflict}
          canSave={editor.canSave}
          onReloadLatest={() => void editor.reloadFromLatest(todo)}
          onOverwrite={() => void editor.handleSave(true)}
        />
      )}

      <div className="min-h-0 flex-1 overflow-hidden">
        {editor.editorPane === 'write' && renderTextarea('h-full px-5 py-4')}

        {editor.editorPane === 'split' && (
          <div className="grid h-full grid-cols-1 divide-y divide-[var(--border-hairline)] md:grid-cols-2 md:divide-x md:divide-y-0">
            <div className="flex min-h-0 flex-col">
              <div className="border-b border-[var(--border-hairline)]/70 bg-[var(--bg-subtle)]/35 px-4 py-1.5 text-[10px] font-semibold uppercase tracking-wider text-[var(--ink-muted)]">
                Markdown Source
              </div>
              {renderTextarea('min-h-0 flex-1 px-4 py-3')}
            </div>
            <div className="flex min-h-0 flex-col bg-[var(--bg-canvas)]/30">
              <div className="border-b border-[var(--border-hairline)]/70 bg-[var(--bg-subtle)]/35 px-4 py-1.5 text-[10px] font-semibold uppercase tracking-wider text-[var(--ink-muted)]">
                Live Preview
              </div>
              <div className="min-h-0 flex-1 overflow-y-auto px-5 py-4">
                <MarkdownPreviewPane content={editor.draftDesc} />
              </div>
            </div>
          </div>
        )}

        {editor.editorPane === 'preview' && (
          <div className="h-full overflow-y-auto px-6 py-5">
            <MarkdownPreviewPane content={editor.draftDesc} />
            <TodoAttachmentGallery attachments={editor.draftAttachments} />
          </div>
        )}
      </div>

      {(editor.draftAttachments.length > 0 || editor.editErr) && (
        <div className="border-t border-[var(--border-hairline)] bg-[var(--bg-canvas)]/40 px-5 py-2">
          <TodoPendingAttachments
            attachments={editor.draftAttachments}
            error={editor.editErr}
            onRemove={editor.removeDraftAttachment}
          />
        </div>
      )}

      <div className="flex flex-wrap items-center justify-between gap-2 border-t border-[var(--border-hairline)] bg-[var(--bg-subtle)]/40 px-5 py-3">
        <span className="text-[11px] text-[var(--ink-muted)]">
          Tip: press{' '}
          <kbd className="rounded border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-1 py-0.5 font-mono-code text-[10px]">
            ⌘/Ctrl+Enter
          </kbd>{' '}
          to save ·{' '}
          <kbd className="rounded border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-1 py-0.5 font-mono-code text-[10px]">
            Esc
          </kbd>{' '}
          to cancel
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
            disabled={
              editor.saving ||
              editor.reloadingConflict ||
              editor.uploadingCount > 0 ||
              !editor.canSave ||
              Boolean(editor.saveConflict)
            }
            onClick={() => void editor.handleSave()}
            className="inline-flex items-center gap-1.5 rounded-lg bg-indigo-600 px-4 py-1.5 text-xs font-medium text-white shadow-xs hover:bg-indigo-500 disabled:cursor-not-allowed disabled:opacity-50"
          >
            <Save className="h-3.5 w-3.5" />
            {editor.uploadingCount > 0 ? 'Uploading…' : 'Save'}
          </button>
        </div>
      </div>
    </>
  );
}
