import {
  Check,
  GitCommitHorizontal,
  Maximize2,
  Plus,
  Save,
  StickyNote,
  ZoomIn,
  ZoomOut,
} from 'lucide-react';

interface CanvasToolbarProps {
  saveError: string | null;
  saveConflict?: string | null;
  reloadingConflict?: boolean;
  canOverwriteConflict?: boolean;
  connectMode: boolean;
  connectFrom: string | null;
  zoom: number;
  saving: boolean;
  savedToast: boolean;
  dirty: boolean;
  onAddStickyNote: () => void;
  onOpenPinModal: () => void;
  onToggleConnectMode: () => void;
  onZoomOut: () => void;
  onZoomIn: () => void;
  onResetView: () => void;
  onSave: () => void;
  onReloadLatest?: () => void;
  onOverwriteConflict?: () => void;
}

export function CanvasToolbar({
  saveError,
  saveConflict = null,
  reloadingConflict = false,
  canOverwriteConflict = true,
  connectMode,
  connectFrom,
  zoom,
  saving,
  savedToast,
  dirty,
  onAddStickyNote,
  onOpenPinModal,
  onToggleConnectMode,
  onZoomOut,
  onZoomIn,
  onResetView,
  onSave,
  onReloadLatest,
  onOverwriteConflict,
}: CanvasToolbarProps) {
  return (
    <div className="z-20 flex flex-wrap items-center justify-between gap-2 border-b border-[var(--border-hairline)] bg-[var(--bg-surface)] px-4 py-2 text-xs">
      {saveConflict && (
        <div
          role="alert"
          className="flex w-full flex-wrap items-center justify-between gap-2 rounded-lg border border-amber-500/40 bg-amber-500/12 px-3 py-1.5 text-amber-900 dark:text-amber-200"
        >
          <span>{saveConflict}</span>
          <div className="flex items-center gap-1.5">
            {onReloadLatest && (
              <button
                type="button"
                disabled={saving || reloadingConflict}
                onClick={onReloadLatest}
                className="rounded-md border border-amber-500/40 bg-[var(--bg-surface)] px-2.5 py-0.5 font-medium hover:border-amber-500 disabled:opacity-50"
              >
                {reloadingConflict ? 'Reloading…' : 'Reload Latest'}
              </button>
            )}
            {onOverwriteConflict && (
              <button
                type="button"
                disabled={saving || reloadingConflict || !canOverwriteConflict}
                onClick={onOverwriteConflict}
                className="rounded-md bg-rose-600 px-2.5 py-0.5 font-medium text-white hover:bg-rose-500 disabled:cursor-not-allowed disabled:opacity-50"
              >
                Overwrite
              </button>
            )}
          </div>
        </div>
      )}
      {saveError && (
        <div
          role="alert"
          className="w-full rounded-lg border border-rose-500/35 bg-rose-500/10 px-3 py-1.5 text-rose-700 dark:text-rose-300"
        >
          {saveError}
        </div>
      )}
      <div className="flex flex-wrap items-center gap-1.5">
        <button
          onClick={onAddStickyNote}
          className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1 font-medium hover:border-amber-400"
        >
          <StickyNote className="h-3.5 w-3.5 text-amber-500" /> Sticky Note
        </button>
        <button
          onClick={onOpenPinModal}
          className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1 font-medium hover:border-indigo-400"
        >
          <Plus className="h-3.5 w-3.5 text-indigo-500" /> Pin Memory / Ref / Asset
        </button>
        <button
          onClick={onToggleConnectMode}
          className={`inline-flex items-center gap-1.5 rounded-lg border px-2.5 py-1 font-medium transition ${
            connectMode
              ? 'border-indigo-500 bg-indigo-500/15 text-indigo-700 dark:text-indigo-300'
              : 'border-[var(--border-hairline)] bg-[var(--bg-canvas)] hover:border-indigo-400'
          }`}
        >
          <GitCommitHorizontal className="h-3.5 w-3.5" />
          {connectMode
            ? connectFrom
              ? 'Click target card…'
              : 'Connect: pick source'
            : 'Connect Cards'}
        </button>
      </div>

      <div className="flex items-center gap-1.5">
        <div className="flex items-center rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-1 py-0.5">
          <button
            onClick={onZoomOut}
            className="rounded p-1 hover:bg-[var(--bg-subtle)]"
            title="Zoom out"
          >
            <ZoomOut className="h-3.5 w-3.5" />
          </button>
          <span className="w-11 text-center font-mono-code text-[11px]">
            {Math.round(zoom * 100)}%
          </span>
          <button
            onClick={onZoomIn}
            className="rounded p-1 hover:bg-[var(--bg-subtle)]"
            title="Zoom in"
          >
            <ZoomIn className="h-3.5 w-3.5" />
          </button>
          <button
            onClick={onResetView}
            className="rounded p-1 hover:bg-[var(--bg-subtle)]"
            title="Reset view"
          >
            <Maximize2 className="h-3.5 w-3.5" />
          </button>
        </div>

        <button
          disabled={saving || reloadingConflict || Boolean(saveConflict)}
          onClick={onSave}
          className={`inline-flex items-center gap-1.5 rounded-lg px-3 py-1.5 font-medium text-white transition ${
            dirty ? 'bg-indigo-600 hover:bg-indigo-500' : 'bg-emerald-600/90 hover:bg-emerald-600'
          }`}
        >
          {savedToast ? <Check className="h-3.5 w-3.5" /> : <Save className="h-3.5 w-3.5" />}
          {saving ? 'Saving…' : savedToast ? 'Saved to OpLog' : dirty ? 'Save Canvas*' : 'Save Canvas'}
        </button>
      </div>
    </div>
  );
}
