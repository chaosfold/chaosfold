import { Link2, X } from 'lucide-react';
import type { AssetRecord } from '../../types';

interface AssetLinkPickerProps {
  query: string;
  onQueryChange: (q: string) => void;
  busy: boolean;
  error?: string | null;
  actionBusy: boolean;
  candidates: AssetRecord[];
  onBind: (asset: AssetRecord) => void;
  onClose: () => void;
}

export function AssetLinkPicker({
  query,
  onQueryChange,
  busy,
  error = null,
  actionBusy,
  candidates,
  onBind,
  onClose,
}: AssetLinkPickerProps) {
  return (
    <div className="space-y-2 rounded-xl border border-indigo-500/30 bg-[var(--bg-canvas)] p-2.5">
      <div className="flex items-center justify-between text-[11px] font-semibold">
        <span className="inline-flex items-center gap-1 text-indigo-700 dark:text-indigo-300">
          <Link2 className="h-3.5 w-3.5" /> Link Catalog Asset
        </span>
        <button
          type="button"
          aria-label="Close asset picker"
          onClick={onClose}
          className="rounded p-0.5 text-[var(--ink-muted)] hover:bg-[var(--bg-subtle)]"
        >
          <X className="h-3.5 w-3.5" />
        </button>
      </div>
      <input
        aria-label="Search catalog assets to link"
        value={query}
        onChange={(e) => onQueryChange(e.target.value)}
        placeholder="Search catalog by title, URI, or folder…"
        className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2.5 py-1 text-xs"
      />
      <div className="max-h-44 space-y-1 overflow-y-auto">
        {busy && candidates.length === 0 ? (
          <div className="py-2 text-center text-[11px] text-[var(--ink-muted)]">
            Loading catalog…
          </div>
        ) : error ? (
          <div className="rounded-lg border border-rose-500/35 bg-rose-500/10 px-2.5 py-2 text-center text-[11px] text-rose-700 dark:text-rose-300">
            {error}
          </div>
        ) : candidates.length === 0 ? (
          <div className="py-2 text-center text-[11px] text-[var(--ink-muted)]">
            No linkable catalog assets found.
          </div>
        ) : (
          candidates.map((cand) => (
            <div
              key={cand.id}
              className="flex items-center justify-between gap-2 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2 py-1.5 text-[11px]"
            >
              <div className="min-w-0">
                <div className="truncate font-medium">{cand.title}</div>
                <div className="truncate font-mono-code text-[10px] text-[var(--ink-muted)]">
                  {cand.uri}
                </div>
              </div>
              <button
                type="button"
                disabled={actionBusy}
                aria-label={`Bind ${cand.title}`}
                onClick={() => onBind(cand)}
                className="shrink-0 rounded-md bg-indigo-600 px-2 py-0.5 text-[10px] font-medium text-white hover:bg-indigo-500 disabled:opacity-40"
              >
                Bind
              </button>
            </div>
          ))
        )}
      </div>
    </div>
  );
}
