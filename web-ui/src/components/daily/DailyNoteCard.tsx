import { CLI_BIN } from '../../branding';
import { AlertTriangle, BookOpen, Save } from 'lucide-react';
import type { DailyDetailResponse } from '../../types';
import { MarkdownView } from '../MarkdownView';
import type { DailyNoteEditorState } from './useDailyNoteEditor';

function DailyNoteEditorForm({
  activeDetail,
  editor,
  onSave,
  onReloadLatest,
}: {
  activeDetail: DailyDetailResponse;
  editor: DailyNoteEditorState;
  onSave: (current: DailyDetailResponse, forceOverwrite: boolean) => void;
  onReloadLatest: () => void;
}) {
  return (
    <div className="space-y-3">
      {editor.saveError && (
        <div
          role="alert"
          className="flex items-center gap-2 rounded-lg border border-rose-500/35 bg-rose-500/10 px-3 py-2 text-xs text-rose-700 dark:text-rose-300"
        >
          <AlertTriangle className="h-4 w-4 shrink-0" />
          <span>{editor.saveError}</span>
        </div>
      )}
      {editor.saveConflict && (
        <div
          role="alert"
          className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-amber-500/35 bg-amber-500/10 px-3 py-2 text-xs text-amber-900 dark:text-amber-200"
        >
          <div className="flex items-center gap-2">
            <AlertTriangle className="h-4 w-4 shrink-0 text-amber-600 dark:text-amber-400" />
            <span>{editor.saveConflict}</span>
          </div>
          <div className="flex items-center gap-1.5">
            <button
              type="button"
              disabled={editor.reloadingConflict || editor.savingNote}
              onClick={onReloadLatest}
              className="rounded-md border border-amber-500/40 bg-[var(--bg-surface)] px-2.5 py-1 text-[11px] font-medium text-amber-900 hover:bg-amber-500/15 disabled:opacity-50 dark:text-amber-200"
            >
              {editor.reloadingConflict ? 'Reloading…' : 'Reload Latest'}
            </button>
            <button
              type="button"
              disabled={editor.savingNote || editor.reloadingConflict || !editor.canOverwriteConflict}
              onClick={() => onSave(activeDetail, true)}
              className="rounded-md bg-amber-600 px-2.5 py-1 text-[11px] font-semibold text-white hover:bg-amber-500 disabled:cursor-not-allowed disabled:opacity-50"
            >
              Overwrite with My Draft
            </button>
          </div>
        </div>
      )}
      <input
        aria-label="Daily headline"
        disabled={editor.reloadingConflict}
        value={editor.draftHeadline}
        onChange={(e) => editor.setDraftHeadline(e.target.value)}
        placeholder="Headline for the day (e.g., Shipped Daily Episodic Log)…"
        className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5 text-xs disabled:opacity-60"
      />
      <textarea
        aria-label="Daily summary"
        rows={2}
        disabled={editor.reloadingConflict}
        value={editor.draftSummary}
        onChange={(e) => editor.setDraftSummary(e.target.value)}
        placeholder="Key technical summary or takeaways…"
        className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5 text-xs disabled:opacity-60"
      />
      <textarea
        aria-label="Personal journal notes"
        rows={3}
        disabled={editor.reloadingConflict}
        value={editor.draftNotes}
        onChange={(e) => editor.setDraftNotes(e.target.value)}
        placeholder="Offline meetings, decisions, or non-code context to remember…"
        className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5 text-xs disabled:opacity-60"
      />
      <div className="flex flex-wrap items-center justify-between gap-2">
        <input
          aria-label="Daily tags"
          disabled={editor.reloadingConflict}
          value={editor.draftTags}
          onChange={(e) => editor.setDraftTags(e.target.value)}
          placeholder="Tags (comma-separated, e.g. architecture, meeting)"
          className="min-w-[240px] flex-1 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5 text-xs disabled:opacity-60"
        />
        <button
          onClick={() => onSave(activeDetail, false)}
          disabled={editor.savingNote || editor.reloadingConflict || Boolean(editor.saveConflict)}
          className="inline-flex items-center gap-1.5 rounded-lg bg-indigo-600 px-3 py-1.5 text-xs font-semibold text-white hover:bg-indigo-500 disabled:opacity-50"
        >
          <Save className="h-3.5 w-3.5" />
          <span>{editor.savingNote ? 'Saving…' : 'Save Daily Note'}</span>
        </button>
      </div>
    </div>
  );
}

export function DailyNoteCard({
  selectedDate,
  activeDetail,
  detailError = null,
  onRetryDetail,
  onReloadLatestNote,
  editor,
  onSave,
}: {
  selectedDate: string;
  activeDetail: DailyDetailResponse | null;
  detailError?: string | null;
  onRetryDetail?: () => void;
  onReloadLatestNote?: () => void;
  editor: DailyNoteEditorState;
  onSave: (current: DailyDetailResponse, forceOverwrite: boolean) => void;
}) {
  const note = activeDetail?.note ?? null;
  const highlights = note?.highlights ?? [];
  const hasNoteContent = Boolean(
    note &&
      (note.headline.trim() ||
        note.summary.trim() ||
        note.user_notes.trim() ||
        note.tags.length > 0 ||
        highlights.length > 0)
  );

  return (
    <section className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4">
      <div className="mb-2 flex items-center gap-2 text-xs font-semibold text-[var(--ink-secondary)]">
        <BookOpen className="h-4 w-4 text-amber-500" />
        <span>Daily Brief &amp; Personal Notes</span>
      </div>

      {activeDetail && detailError && (
        <div
          role="alert"
          className="mb-3 flex flex-wrap items-center justify-between gap-2 rounded-lg border border-rose-500/35 bg-rose-500/10 px-3 py-2 text-xs text-rose-700 dark:text-rose-300"
        >
          <span>{detailError}</span>
          {onRetryDetail && (
            <button
              type="button"
              onClick={onRetryDetail}
              className="rounded-md border border-rose-500/40 bg-[var(--bg-surface)] px-2 py-0.5 text-[11px] font-medium hover:bg-rose-500/10"
            >
              Retry
            </button>
          )}
        </div>
      )}

      {!activeDetail ? (
        detailError ? (
          <div
            role="alert"
            className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-rose-500/35 bg-rose-500/10 px-3 py-2 text-xs text-rose-700 dark:text-rose-300"
          >
            <span>{detailError}</span>
            {onRetryDetail && (
              <button
                type="button"
                onClick={onRetryDetail}
                className="rounded-md border border-rose-500/40 bg-[var(--bg-surface)] px-2 py-0.5 text-[11px] font-medium hover:bg-rose-500/10"
              >
                Retry
              </button>
            )}
          </div>
        ) : (
          <p className="text-xs text-[var(--ink-muted)]">Loading daily dossier for {selectedDate}…</p>
        )
      ) : editor.editing ? (
        <DailyNoteEditorForm
          activeDetail={activeDetail}
          editor={editor}
          onSave={onSave}
          onReloadLatest={
            onReloadLatestNote ?? (() => void editor.reloadFromLatest(activeDetail.note))
          }
        />
      ) : hasNoteContent && note ? (
        <div className="space-y-2 text-xs">
          {note.headline && (
            <div className="text-sm font-semibold text-[var(--ink-primary)]">{note.headline}</div>
          )}
          {note.summary && (
            <MarkdownView
              content={note.summary}
              parseFrontmatter={false}
              className="text-[var(--ink-secondary)]"
            />
          )}
          {highlights.length > 0 && (
            <ul className="list-disc space-y-1 pl-4 text-[var(--ink-secondary)]">
              {highlights.map((h, idx) => (
                <li key={`${idx}:${h}`}>{h}</li>
              ))}
            </ul>
          )}
          {note.user_notes && (
            <div className="rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)]/70 p-2.5">
              <MarkdownView content={note.user_notes} parseFrontmatter={false} />
            </div>
          )}
          {note.tags.length > 0 && (
            <div className="flex flex-wrap gap-1.5 pt-1">
              {note.tags.map((t) => (
                <span
                  key={t}
                  className="rounded-full bg-indigo-500/12 px-2 py-0.5 text-[10px] font-medium text-indigo-700 dark:text-indigo-300"
                >
                  #{t}
                </span>
              ))}
            </div>
          )}
        </div>
      ) : (
        <p className="text-xs text-[var(--ink-muted)]">
          No Daily Brief saved for {selectedDate}. Click <strong>Edit Brief / Note</strong> or run{' '}
          <code className="font-mono-code">
            {CLI_BIN} daily note {selectedDate} --headline &quot;...&quot;
          </code>{' '}
          to capture key context.
        </p>
      )}
    </section>
  );
}
