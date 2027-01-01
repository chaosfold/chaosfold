import { AlertTriangle, Save } from 'lucide-react';
import type { Workstream } from '../../types';
import type { WorkstreamDraftFields } from './workstreamModel';

interface WorkstreamEditorPaneProps {
  detail: Workstream;
  draft: WorkstreamDraftFields;
  saving?: boolean;
  reloadingConflict?: boolean;
  canOverwriteConflict?: boolean;
  saveConflict: string | null;
  saveError?: string | null;
  onPatchDraft: (patch: Partial<WorkstreamDraftFields>) => void;
  onCancel: () => void;
  onSave: (forceOverwrite?: boolean) => void;
  onReloadLatest: () => void;
}

function WorkstreamConflictNotice({
  detailRevision,
  baseRevision,
  saving,
  reloadingConflict,
  canOverwriteConflict,
  saveConflict,
  onSave,
  onReloadLatest,
}: {
  detailRevision: string;
  baseRevision: string;
  saving: boolean;
  reloadingConflict: boolean;
  canOverwriteConflict: boolean;
  saveConflict: string | null;
  onSave: (forceOverwrite?: boolean) => void;
  onReloadLatest: () => void;
}) {
  if (saveConflict) {
    return (
      <div
        role="alert"
        className="mb-3 flex flex-wrap items-center justify-between gap-2 rounded-xl border border-amber-500/40 bg-amber-500/10 px-3 py-2 text-xs text-amber-900 dark:text-amber-200"
      >
        <span className="flex items-center gap-1.5 font-medium">
          <AlertTriangle className="h-3.5 w-3.5 shrink-0 text-amber-600 dark:text-amber-400" />
          {saveConflict}
        </span>
        <div className="flex items-center gap-1.5">
          <button
            type="button"
            disabled={saving || reloadingConflict}
            onClick={onReloadLatest}
            className="rounded-lg border border-amber-500/40 bg-[var(--bg-surface)] px-2.5 py-1 text-[11px] font-medium hover:border-indigo-500 disabled:opacity-50"
          >
            {reloadingConflict ? 'Reloading…' : 'Reload Latest'}
          </button>
          <button
            type="button"
            disabled={saving || reloadingConflict || !canOverwriteConflict}
            onClick={() => onSave(true)}
            className="rounded-lg bg-amber-600 px-2.5 py-1 text-[11px] font-medium text-white hover:bg-amber-500 disabled:cursor-not-allowed disabled:opacity-50"
          >
            Overwrite with My Draft
          </button>
        </div>
      </div>
    );
  }
  if (detailRevision === baseRevision) return null;
  return (
    <div
      role="alert"
      className="mb-3 flex flex-wrap items-center justify-between gap-2 rounded-xl border border-amber-500/35 bg-amber-500/10 px-3 py-2 text-xs text-amber-900 dark:text-amber-200"
    >
      <span className="flex items-center gap-1.5 font-medium">
        <AlertTriangle className="h-3.5 w-3.5 shrink-0 text-amber-600 dark:text-amber-400" />
        Updated remotely while you were editing. Reload latest or save to review conflicts.
      </span>
      <button
        type="button"
        disabled={saving || reloadingConflict}
        onClick={onReloadLatest}
        className="rounded-lg border border-amber-500/40 bg-[var(--bg-surface)] px-2.5 py-1 text-[11px] font-medium hover:border-indigo-500 disabled:opacity-50"
      >
        {reloadingConflict ? 'Reloading…' : 'Reload Latest'}
      </button>
    </div>
  );
}

export function WorkstreamEditorPane({
  detail,
  draft,
  saving = false,
  reloadingConflict = false,
  canOverwriteConflict = true,
  saveConflict,
  saveError = null,
  onPatchDraft,
  onCancel,
  onSave,
  onReloadLatest,
}: WorkstreamEditorPaneProps) {
  return (
    <div className="flex-1 overflow-y-auto p-3.5 sm:p-6">
      <div className="mx-auto max-w-4xl rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-5">
        <div className="mb-3 flex items-center justify-between border-b border-[var(--border-hairline)] pb-3">
          <span className="text-xs font-semibold uppercase tracking-wider text-[var(--ink-secondary)]">
            Edit Workstream State & Structured Slots
          </span>
          <div className="flex gap-1.5">
            <button
              type="button"
              onClick={onCancel}
              className="rounded-lg border border-[var(--border-hairline)] px-2.5 py-1 text-xs"
            >
              Cancel
            </button>
            <button
              type="button"
              disabled={saving || reloadingConflict || Boolean(saveConflict)}
              onClick={() => onSave(false)}
              className="inline-flex items-center gap-1 rounded-lg bg-indigo-600 px-3 py-1 text-xs font-medium text-white disabled:cursor-not-allowed disabled:opacity-50"
            >
              <Save className="h-3.5 w-3.5" /> {saving ? 'Saving…' : 'Save'}
            </button>
          </div>
        </div>

        {saveError && (
          <div
            role="alert"
            className="mb-3 flex items-center gap-2 rounded-xl border border-rose-500/40 bg-rose-500/10 px-3 py-2 text-xs text-rose-700 dark:text-rose-300"
          >
            <AlertTriangle className="h-3.5 w-3.5 shrink-0" />
            <span>{saveError}</span>
          </div>
        )}

        <WorkstreamConflictNotice
          detailRevision={detail.revision}
          baseRevision={draft.baseRevision}
          saving={saving}
          reloadingConflict={reloadingConflict}
          canOverwriteConflict={canOverwriteConflict}
          saveConflict={saveConflict}
          onSave={onSave}
          onReloadLatest={onReloadLatest}
        />

        <div className="space-y-3">
          <input
            disabled={reloadingConflict}
            value={draft.goal}
            onChange={(e) => onPatchDraft({ goal: e.target.value })}
            placeholder="Workstream goal"
            className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5 text-xs disabled:opacity-60"
          />
          <div className="grid gap-2.5 sm:grid-cols-2">
            <div>
              <label className="mb-1 block text-[10px] font-semibold uppercase text-[var(--ink-muted)]">
                Key Decisions / Done (1 per line)
              </label>
              <textarea
                rows={3}
                disabled={reloadingConflict}
                value={draft.decisions}
                onChange={(e) => onPatchDraft({ decisions: e.target.value })}
                className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-2 text-xs disabled:opacity-60"
              />
            </div>
            <div>
              <label className="mb-1 block text-[10px] font-semibold uppercase text-[var(--ink-muted)]">
                Next Steps (1 per line)
              </label>
              <textarea
                rows={3}
                disabled={reloadingConflict}
                value={draft.nextSteps}
                onChange={(e) => onPatchDraft({ nextSteps: e.target.value })}
                className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-2 text-xs disabled:opacity-60"
              />
            </div>
            <div>
              <label className="mb-1 block text-[10px] font-semibold uppercase text-[var(--ink-muted)]">
                Blockers (1 per line)
              </label>
              <textarea
                rows={2}
                disabled={reloadingConflict}
                value={draft.blockers}
                onChange={(e) => onPatchDraft({ blockers: e.target.value })}
                className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-2 text-xs disabled:opacity-60"
              />
            </div>
            <div>
              <label className="mb-1 block text-[10px] font-semibold uppercase text-[var(--ink-muted)]">
                Open Questions (1 per line)
              </label>
              <textarea
                rows={2}
                disabled={reloadingConflict}
                value={draft.openQuestions}
                onChange={(e) => onPatchDraft({ openQuestions: e.target.value })}
                className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-2 text-xs disabled:opacity-60"
              />
            </div>
          </div>
          <textarea
            rows={18}
            disabled={reloadingConflict}
            value={draft.currentState}
            onChange={(e) => onPatchDraft({ currentState: e.target.value })}
            className="font-mono-code w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-3 text-xs leading-relaxed disabled:opacity-60"
          />
        </div>
      </div>
    </div>
  );
}
