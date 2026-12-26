import { AlertTriangle, Save } from 'lucide-react';
import type { Workstream } from '../../types';
import type { WorkstreamDraftFields } from './workstreamModel';

interface WorkstreamEditorPaneProps {
  detail: Workstream;
  draft: WorkstreamDraftFields;
  saveConflict: string | null;
  onPatchDraft: (patch: Partial<WorkstreamDraftFields>) => void;
  onCancel: () => void;
  onSave: (forceOverwrite?: boolean) => void;
  onReloadLatest: () => void;
}

export function WorkstreamEditorPane({
  detail,
  draft,
  saveConflict,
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
              onClick={onCancel}
              className="rounded-lg border border-[var(--border-hairline)] px-2.5 py-1 text-xs"
            >
              Cancel
            </button>
            <button
              onClick={() => onSave(false)}
              className="inline-flex items-center gap-1 rounded-lg bg-indigo-600 px-3 py-1 text-xs font-medium text-white"
            >
              <Save className="h-3.5 w-3.5" /> Save
            </button>
          </div>
        </div>

        {(detail.revision !== draft.baseRevision || saveConflict) && (
          <div
            role="alert"
            className="mb-3 flex flex-wrap items-center justify-between gap-2 rounded-xl border border-amber-500/40 bg-amber-500/10 px-3 py-2 text-xs text-amber-900 dark:text-amber-200"
          >
            <span className="flex items-center gap-1.5 font-medium">
              <AlertTriangle className="h-3.5 w-3.5 shrink-0 text-amber-600 dark:text-amber-400" />
              {saveConflict ||
                'Updated remotely while you were editing. Reload latest or explicitly overwrite with your draft.'}
            </span>
            <div className="flex items-center gap-1.5">
              <button
                type="button"
                onClick={onReloadLatest}
                className="rounded-lg border border-amber-500/40 bg-[var(--bg-surface)] px-2.5 py-1 text-[11px] font-medium hover:border-indigo-500"
              >
                Reload Latest
              </button>
              <button
                type="button"
                onClick={() => onSave(true)}
                className="rounded-lg bg-amber-600 px-2.5 py-1 text-[11px] font-medium text-white hover:bg-amber-500"
              >
                Overwrite with My Draft
              </button>
            </div>
          </div>
        )}

        <div className="space-y-3">
          <input
            value={draft.goal}
            onChange={(e) => onPatchDraft({ goal: e.target.value })}
            placeholder="Workstream goal"
            className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5 text-xs"
          />
          <div className="grid gap-2.5 sm:grid-cols-2">
            <div>
              <label className="mb-1 block text-[10px] font-semibold uppercase text-[var(--ink-muted)]">
                Key Decisions / Done (1 per line)
              </label>
              <textarea
                rows={3}
                value={draft.decisions}
                onChange={(e) => onPatchDraft({ decisions: e.target.value })}
                className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-2 text-xs"
              />
            </div>
            <div>
              <label className="mb-1 block text-[10px] font-semibold uppercase text-[var(--ink-muted)]">
                Next Steps (1 per line)
              </label>
              <textarea
                rows={3}
                value={draft.nextSteps}
                onChange={(e) => onPatchDraft({ nextSteps: e.target.value })}
                className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-2 text-xs"
              />
            </div>
            <div>
              <label className="mb-1 block text-[10px] font-semibold uppercase text-[var(--ink-muted)]">
                Blockers (1 per line)
              </label>
              <textarea
                rows={2}
                value={draft.blockers}
                onChange={(e) => onPatchDraft({ blockers: e.target.value })}
                className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-2 text-xs"
              />
            </div>
            <div>
              <label className="mb-1 block text-[10px] font-semibold uppercase text-[var(--ink-muted)]">
                Open Questions (1 per line)
              </label>
              <textarea
                rows={2}
                value={draft.openQuestions}
                onChange={(e) => onPatchDraft({ openQuestions: e.target.value })}
                className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-2 text-xs"
              />
            </div>
          </div>
          <textarea
            rows={18}
            value={draft.currentState}
            onChange={(e) => onPatchDraft({ currentState: e.target.value })}
            className="font-mono-code w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-3 text-xs leading-relaxed"
          />
        </div>
      </div>
    </div>
  );
}
