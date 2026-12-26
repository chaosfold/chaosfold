import { X } from 'lucide-react';
import type { PromoteDraft } from './useLearningsState';

interface PromoteLearningModalProps {
  draft: PromoteDraft;
  promoting: boolean;
  onPatchDraft: (patch: Partial<PromoteDraft>) => void;
  onClose: () => void;
  onSubmit: () => void;
}

export function PromoteLearningModal({
  draft,
  promoting,
  onPatchDraft,
  onClose,
  onSubmit,
}: PromoteLearningModalProps) {
  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/35 p-4"
      onClick={onClose}
    >
      <div
        className="w-full max-w-xl space-y-3 rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-5 shadow-2xl"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="flex items-center justify-between">
          <h3 className="text-sm font-semibold">Promote Learning into Memory Graph</h3>
          <button onClick={onClose} className="rounded p-1 hover:bg-[var(--bg-subtle)]">
            <X className="h-4 w-4" />
          </button>
        </div>
        <div className="space-y-2.5 text-xs">
          <div>
            <label className="mb-1 block font-medium text-[var(--ink-secondary)]">
              Target Memory Key
            </label>
            <input
              value={draft.key}
              onChange={(e) => onPatchDraft({ key: e.target.value })}
              className="font-mono-code w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5"
            />
          </div>
          <div>
            <label className="mb-1 block font-medium text-[var(--ink-secondary)]">Title</label>
            <input
              value={draft.title}
              onChange={(e) => onPatchDraft({ title: e.target.value })}
              className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5"
            />
          </div>
          <div>
            <label className="mb-1 block font-medium text-[var(--ink-secondary)]">
              Description
            </label>
            <textarea
              rows={2}
              value={draft.description}
              onChange={(e) => onPatchDraft({ description: e.target.value })}
              className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5"
            />
          </div>
          <div>
            <label className="mb-1 block font-medium text-[var(--ink-secondary)]">
              Markdown Body
            </label>
            <textarea
              rows={8}
              value={draft.body}
              onChange={(e) => onPatchDraft({ body: e.target.value })}
              className="font-mono-code w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5"
            />
          </div>
        </div>
        <div className="flex justify-end gap-2">
          <button
            onClick={onClose}
            className="rounded-lg border border-[var(--border-hairline)] px-3 py-1.5 text-xs"
          >
            Cancel
          </button>
          <button
            disabled={promoting}
            onClick={onSubmit}
            className="rounded-lg bg-indigo-600 px-4 py-1.5 text-xs font-medium text-white hover:bg-indigo-500"
          >
            {promoting ? 'Promoting…' : 'Upsert Memory & Mark Promoted'}
          </button>
        </div>
      </div>
    </div>
  );
}
