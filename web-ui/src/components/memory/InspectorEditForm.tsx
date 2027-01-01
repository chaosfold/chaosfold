import { AlertTriangle } from 'lucide-react';
import type { MemoryRecord } from '../../types';
import type { MemoryDraft } from './inspectorTypes';

interface InspectorEditFormProps {
  activeMemory: MemoryRecord;
  draft: MemoryDraft;
  saving: boolean;
  reloadingConflict?: boolean;
  canOverwriteConflict?: boolean;
  saveConflict: string | null;
  onPatchDraft: (patch: Partial<MemoryDraft>) => void;
  onReloadLatest: (m: MemoryRecord) => void;
  onSave: (m: MemoryRecord, forceOverwrite?: boolean) => void;
  onCancel: () => void;
}

const LAYER_OPTIONS = ['abstract', 'summary', 'detailed', 'procedural'] as const;
const STATUS_OPTIONS = ['active', 'superseded', 'archived'] as const;
const FRESHNESS_OPTIONS = ['conceptual', 'workflow', 'code-env'] as const;

function buildSelectOptions(
  base: readonly string[],
  originalValue: string,
  draftValue: string
): string[] {
  const out = [...base];
  for (const val of [originalValue, draftValue]) {
    if (val && !out.includes(val)) out.push(val);
  }
  return out;
}

function InspectorConflictBanner({
  saveConflict,
  saving,
  reloadingConflict,
  canOverwriteConflict,
  onReloadLatest,
  onOverwrite,
}: {
  saveConflict: string;
  saving: boolean;
  reloadingConflict: boolean;
  canOverwriteConflict: boolean;
  onReloadLatest: () => void;
  onOverwrite: () => void;
}) {
  return (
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
          disabled={saving || reloadingConflict}
          onClick={onReloadLatest}
          className="rounded-md border border-amber-500/40 bg-[var(--bg-surface)] px-2.5 py-1 text-[11px] font-medium text-amber-900 hover:bg-amber-500/15 disabled:cursor-not-allowed disabled:opacity-50 dark:text-amber-200"
        >
          {reloadingConflict ? 'Reloading…' : 'Reload Latest'}
        </button>
        <button
          type="button"
          disabled={saving || reloadingConflict || !canOverwriteConflict}
          onClick={onOverwrite}
          className="rounded-md bg-amber-600 px-2.5 py-1 text-[11px] font-semibold text-white hover:bg-amber-500 disabled:cursor-not-allowed disabled:opacity-50"
        >
          Overwrite with My Draft
        </button>
      </div>
    </div>
  );
}

export function InspectorEditForm({
  activeMemory,
  draft,
  saving,
  reloadingConflict = false,
  canOverwriteConflict = true,
  saveConflict,
  onPatchDraft,
  onReloadLatest,
  onSave,
  onCancel,
}: InspectorEditFormProps) {
  const layerOpts = buildSelectOptions(LAYER_OPTIONS, activeMemory.layer, draft.layer);
  const statusOpts = buildSelectOptions(STATUS_OPTIONS, activeMemory.status, draft.status);
  const freshnessOpts = buildSelectOptions(
    FRESHNESS_OPTIONS,
    activeMemory.freshness_profile,
    draft.freshness
  );

  return (
    <div className="space-y-3">
      {saveConflict && (
        <InspectorConflictBanner
          saveConflict={saveConflict}
          saving={saving}
          reloadingConflict={reloadingConflict}
          canOverwriteConflict={canOverwriteConflict}
          onReloadLatest={() => onReloadLatest(activeMemory)}
          onOverwrite={() => onSave(activeMemory, true)}
        />
      )}
      <div>
        <label className="mb-1 block text-xs font-medium text-[var(--ink-secondary)]">Title</label>
        <input
          disabled={reloadingConflict}
          value={draft.title}
          onChange={(e) => onPatchDraft({ title: e.target.value })}
          className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5 text-sm disabled:opacity-60"
        />
      </div>
      <div className="grid grid-cols-3 gap-2">
        <div>
          <label className="mb-1 block text-xs font-medium text-[var(--ink-secondary)]">Layer</label>
          <select
            disabled={reloadingConflict}
            value={draft.layer}
            onChange={(e) => onPatchDraft({ layer: e.target.value })}
            className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1.5 text-xs disabled:opacity-60"
          >
            {layerOpts.map((opt) => (
              <option key={opt} value={opt}>{opt}</option>
            ))}
          </select>
        </div>
        <div>
          <label className="mb-1 block text-xs font-medium text-[var(--ink-secondary)]">Status</label>
          <select
            disabled={reloadingConflict}
            value={draft.status}
            onChange={(e) => onPatchDraft({ status: e.target.value })}
            className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1.5 text-xs disabled:opacity-60"
          >
            {statusOpts.map((opt) => (
              <option key={opt} value={opt}>{opt}</option>
            ))}
          </select>
        </div>
        <div>
          <label className="mb-1 block text-xs font-medium text-[var(--ink-secondary)]">
            Freshness
          </label>
          <select
            disabled={reloadingConflict}
            value={draft.freshness}
            onChange={(e) => onPatchDraft({ freshness: e.target.value })}
            className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1.5 text-xs disabled:opacity-60"
          >
            {freshnessOpts.map((opt) => (
              <option key={opt} value={opt}>{opt}</option>
            ))}
          </select>
        </div>
      </div>
      <label className="inline-flex items-center gap-2 text-xs text-[var(--ink-secondary)]">
        <input
          type="checkbox"
          disabled={reloadingConflict}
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
          disabled={reloadingConflict}
          value={draft.description}
          onChange={(e) => onPatchDraft({ description: e.target.value })}
          className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-2 text-xs leading-relaxed disabled:opacity-60"
        />
      </div>
      <div>
        <label className="mb-1 block text-xs font-medium text-[var(--ink-secondary)]">
          Full Markdown Body
        </label>
        <textarea
          rows={16}
          disabled={reloadingConflict}
          value={draft.body}
          onChange={(e) => onPatchDraft({ body: e.target.value })}
          className="font-mono-code w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-2 text-xs leading-relaxed disabled:opacity-60"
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
          disabled={saving || reloadingConflict || Boolean(saveConflict)}
          onClick={() => onSave(activeMemory)}
          className="rounded-lg bg-indigo-600 px-3.5 py-1.5 text-xs font-medium text-white hover:bg-indigo-500 disabled:cursor-not-allowed disabled:opacity-50"
        >
          Save Changes
        </button>
      </div>
    </div>
  );
}
