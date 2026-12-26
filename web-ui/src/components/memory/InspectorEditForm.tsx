import { AlertTriangle } from 'lucide-react';
import type { MemoryRecord } from '../../types';
import type { MemoryDraft } from './inspectorTypes';

interface InspectorEditFormProps {
  activeMemory: MemoryRecord;
  draft: MemoryDraft;
  saving: boolean;
  saveConflict: string | null;
  onPatchDraft: (patch: Partial<MemoryDraft>) => void;
  onReloadLatest: (m: MemoryRecord) => void;
  onSave: (m: MemoryRecord, forceOverwrite?: boolean) => void;
  onCancel: () => void;
}

export function InspectorEditForm({
  activeMemory,
  draft,
  saving,
  saveConflict,
  onPatchDraft,
  onReloadLatest,
  onSave,
  onCancel,
}: InspectorEditFormProps) {
  return (
    <div className="space-y-3">
      {saveConflict && (
        <div
          role="alert"
          className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-amber-500/35 bg-amber-500/10 px-3 py-2 text-xs text-amber-900 dark:text-amber-200"
        >
          <div className="flex items-center gap-2">
            <AlertTriangle className="h-4 w-4 shrink-0 text-amber-600 dark:text-amber-400" />
            <span>{saveConflict}</span>
          </div>
          <div className="flex items-center gap-1.5">
            <button
              type="button"
              onClick={() => onReloadLatest(activeMemory)}
              className="rounded-md border border-amber-500/40 bg-[var(--bg-surface)] px-2.5 py-1 text-[11px] font-medium text-amber-900 hover:bg-amber-500/15 dark:text-amber-200"
            >
              Reload Latest
            </button>
            <button
              type="button"
              disabled={saving}
              onClick={() => onSave(activeMemory, true)}
              className="rounded-md bg-amber-600 px-2.5 py-1 text-[11px] font-semibold text-white hover:bg-amber-500 disabled:opacity-50"
            >
              Overwrite with My Draft
            </button>
          </div>
        </div>
      )}
      <div>
        <label className="mb-1 block text-xs font-medium text-[var(--ink-secondary)]">Title</label>
        <input
          value={draft.title}
          onChange={(e) => onPatchDraft({ title: e.target.value })}
          className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5 text-sm"
        />
      </div>
      <div className="grid grid-cols-3 gap-2">
        <div>
          <label className="mb-1 block text-xs font-medium text-[var(--ink-secondary)]">Layer</label>
          <select
            value={draft.layer}
            onChange={(e) => onPatchDraft({ layer: e.target.value })}
            className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1.5 text-xs"
          >
            <option value="abstract">abstract</option>
            <option value="detailed">detailed</option>
            <option value="procedural">procedural</option>
          </select>
        </div>
        <div>
          <label className="mb-1 block text-xs font-medium text-[var(--ink-secondary)]">Status</label>
          <select
            value={draft.status}
            onChange={(e) => onPatchDraft({ status: e.target.value })}
            className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1.5 text-xs"
          >
            <option value="active">active</option>
            <option value="superseded">superseded</option>
            <option value="archived">archived</option>
          </select>
        </div>
        <div>
          <label className="mb-1 block text-xs font-medium text-[var(--ink-secondary)]">
            Freshness
          </label>
          <select
            value={draft.freshness}
            onChange={(e) => onPatchDraft({ freshness: e.target.value })}
            className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1.5 text-xs"
          >
            <option value="conceptual">conceptual</option>
            <option value="workflow">workflow</option>
            <option value="volatile">volatile</option>
          </select>
        </div>
      </div>
      <label className="inline-flex items-center gap-2 text-xs text-[var(--ink-secondary)]">
        <input
          type="checkbox"
          checked={draft.isInit}
          onChange={(e) => onPatchDraft({ isInit: e.target.checked })}
          className="rounded border-[var(--border-hairline)]"
        />
        Include in <code className="font-mono-code">init_set</code> (Graph-First entry root)
      </label>
      <div>
        <label className="mb-1 block text-xs font-medium text-[var(--ink-secondary)]">
          Description (shown first during Graph Navigation)
        </label>
        <textarea
          rows={3}
          value={draft.description}
          onChange={(e) => onPatchDraft({ description: e.target.value })}
          className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-2 text-xs leading-relaxed"
        />
      </div>
      <div>
        <label className="mb-1 block text-xs font-medium text-[var(--ink-secondary)]">
          Full Markdown Body
        </label>
        <textarea
          rows={16}
          value={draft.body}
          onChange={(e) => onPatchDraft({ body: e.target.value })}
          className="font-mono-code w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-2 text-xs leading-relaxed"
        />
      </div>
      <div className="flex justify-end gap-2">
        <button
          onClick={onCancel}
          className="rounded-lg border border-[var(--border-hairline)] px-3 py-1.5 text-xs hover:bg-[var(--bg-subtle)]"
        >
          Cancel
        </button>
        <button
          disabled={saving}
          onClick={() => onSave(activeMemory)}
          className="rounded-lg bg-indigo-600 px-3.5 py-1.5 text-xs font-medium text-white hover:bg-indigo-500"
        >
          Save Changes
        </button>
      </div>
    </div>
  );
}
