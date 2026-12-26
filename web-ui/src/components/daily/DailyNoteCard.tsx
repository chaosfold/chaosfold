import { CLI_BIN } from '../../branding';
import { AlertTriangle, BookOpen, Save } from 'lucide-react';
import type { DailyDetailResponse } from '../../types';
import { MarkdownView } from '../MarkdownView';
import type { DailyNoteEditorState } from './useDailyNoteEditor';

function DailyNoteEditorForm({
  activeDetail,
  editor,
  onSave,
}: {
  activeDetail: DailyDetailResponse;
  editor: DailyNoteEditorState;
  onSave: (current: DailyDetailResponse, forceOverwrite: boolean) => void;
}) {
  return (
    <div className="space-y-3">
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
              onClick={() => editor.syncDraftsFromNote(activeDetail.note)}
              className="rounded-md border border-amber-500/40 bg-[var(--bg-surface)] px-2.5 py-1 text-[11px] font-medium text-amber-900 hover:bg-amber-500/15 dark:text-amber-200"
            >
              Reload Latest
            </button>
            <button
              type="button"
              disabled={editor.savingNote}
              onClick={() => onSave(activeDetail, true)}
              className="rounded-md bg-amber-600 px-2.5 py-1 text-[11px] font-semibold text-white hover:bg-amber-500 disabled:opacity-50"
            >
              Overwrite with My Draft
            </button>
          </div>
        </div>
      )}
      <input
        aria-label="Daily headline"
        value={editor.draftHeadline}
        onChange={(e) => editor.setDraftHeadline(e.target.value)}
        placeholder="Headline for the day (e.g., Shipped Daily Episodic Log)…"
        className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5 text-xs"
      />
      <textarea
        aria-label="Daily summary"
        rows={2}
        value={editor.draftSummary}
        onChange={(e) => editor.setDraftSummary(e.target.value)}
        placeholder="Key technical summary or takeaways…"
        className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5 text-xs"
      />
      <textarea
        aria-label="Personal journal notes"
        rows={3}
        value={editor.draftNotes}
        onChange={(e) => editor.setDraftNotes(e.target.value)}
        placeholder="Offline meetings, decisions, or non-code context to remember…"
        className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5 text-xs"
      />
      <div className="flex flex-wrap items-center justify-between gap-2">
        <input
          aria-label="Daily tags"
          value={editor.draftTags}
          onChange={(e) => editor.setDraftTags(e.target.value)}
          placeholder="Tags (comma-separated, e.g. architecture, meeting)"
          className="min-w-[240px] flex-1 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5 text-xs"
        />
        <button
          onClick={() => onSave(activeDetail, false)}
          disabled={editor.savingNote}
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
  editor,
  onSave,
}: {
  selectedDate: string;
  activeDetail: DailyDetailResponse | null;
  editor: DailyNoteEditorState;
  onSave: (current: DailyDetailResponse, forceOverwrite: boolean) => void;
}) {
  return (
    <section className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4">
      <div className="mb-2 flex items-center gap-2 text-xs font-semibold text-[var(--ink-secondary)]">
        <BookOpen className="h-4 w-4 text-amber-500" />
        <span>Daily Brief &amp; Personal Notes</span>
      </div>

      {!activeDetail ? (
        <p className="text-xs text-[var(--ink-muted)]">Loading daily dossier for {selectedDate}…</p>
      ) : editor.editing ? (
        <DailyNoteEditorForm activeDetail={activeDetail} editor={editor} onSave={onSave} />
      ) : activeDetail.note ? (
        <div className="space-y-2 text-xs">
          {activeDetail.note.headline && (
            <div className="text-sm font-semibold text-[var(--ink-primary)]">
              {activeDetail.note.headline}
            </div>
          )}
          {activeDetail.note.summary && (
            <MarkdownView
              content={activeDetail.note.summary}
              parseFrontmatter={false}
              className="text-[var(--ink-secondary)]"
            />
          )}
          {activeDetail.note.user_notes && (
            <div className="rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)]/70 p-2.5">
              <MarkdownView content={activeDetail.note.user_notes} parseFrontmatter={false} />
            </div>
          )}
          {activeDetail.note.tags.length > 0 && (
            <div className="flex flex-wrap gap-1.5 pt-1">
              {activeDetail.note.tags.map((t) => (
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
