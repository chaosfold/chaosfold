import { X } from 'lucide-react';
import { formatBytes } from '../../lib/api';
import type { AssetCandidateRecord } from '../../types';

interface CandidatesModalProps {
  open: boolean;
  busy: boolean;
  error?: string | null;
  busyPaths?: Set<string>;
  candidates: AssetCandidateRecord[];
  candPaths: Record<string, string>;
  onClose: () => void;
  onRetry?: () => void;
  onPathChange: (path: string, value: string) => void;
  onIndex: (cand: AssetCandidateRecord) => void;
  onDismiss: (path: string) => void;
}

export function CandidatesModal({
  open,
  busy,
  error,
  busyPaths,
  candidates,
  candPaths,
  onClose,
  onRetry,
  onPathChange,
  onIndex,
  onDismiss,
}: CandidatesModalProps) {
  if (!open) return null;
  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/35 p-4"
      onClick={onClose}
    >
      <div
        className="w-full max-w-2xl space-y-3 rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-5 shadow-2xl"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="flex items-center justify-between">
          <h3 className="text-sm font-semibold">Discovered Data Candidates (Zero-Copy)</h3>
          <button
            type="button"
            aria-label="Close candidates"
            onClick={onClose}
            className="rounded p-1 hover:bg-[var(--bg-subtle)]"
          >
            <X className="h-4 w-4" />
          </button>
        </div>
        <p className="text-xs text-[var(--ink-secondary)]">
          Data files & cloud paths passively observed during Agent sessions. Indexing creates a metadata pointer + virtual folder tag while leaving the original file completely untouched.
        </p>
        {error && (
          <div
            role="alert"
            className="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-rose-500/35 bg-rose-500/10 px-3 py-2 text-xs text-rose-700 dark:text-rose-300"
          >
            <span>{error}</span>
            {onRetry && (
              <button
                type="button"
                onClick={onRetry}
                className="shrink-0 rounded-md border border-rose-500/40 px-2 py-0.5 text-[11px] font-medium hover:bg-rose-500/15"
              >
                Retry
              </button>
            )}
          </div>
        )}
        {busy ? (
          <div className="py-6 text-center text-xs text-[var(--ink-muted)]">Loading candidates…</div>
        ) : candidates.length === 0 ? (
          error ? null : (
            <div className="rounded-xl border border-dashed border-[var(--border-hairline)] p-4 text-center text-xs text-[var(--ink-muted)]">
              No pending unindexed data candidates.
            </div>
          )
        ) : (
          <div className="max-h-96 space-y-2 overflow-y-auto">
            {candidates.map((c) => {
              const rowBusy = Boolean(busyPaths?.has(c.path));
              return (
                <div
                  key={c.path}
                  className="space-y-2 rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-3 text-xs"
                >
                  <div className="flex items-center justify-between gap-2">
                    <span className="truncate font-mono-code font-medium">{c.path}</span>
                    <span className="shrink-0 rounded bg-sky-500/15 px-1.5 py-0.5 text-[10px] font-semibold text-sky-700 dark:text-sky-300">
                      {c.kind_hint} · {formatBytes(c.byte_size)} · ×{c.seen_count}
                    </span>
                  </div>
                  <div className="flex flex-wrap items-center gap-2">
                    <input
                      list="wb-virtual-folders"
                      aria-label={`Virtual path for ${c.path}`}
                      value={candPaths[c.path] ?? ''}
                      onChange={(e) => onPathChange(c.path, e.target.value)}
                      placeholder="Virtual folder path (e.g. Analytics/Events)"
                      className="min-w-0 flex-1 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2.5 py-1 text-xs"
                    />
                    <button
                      type="button"
                      disabled={rowBusy}
                      onClick={() => onIndex(c)}
                      className="rounded-lg bg-indigo-600 px-3 py-1 text-xs font-medium text-white hover:bg-indigo-500 disabled:opacity-50"
                    >
                      {rowBusy ? 'Indexing…' : 'Index Zero-Copy'}
                    </button>
                    <button
                      type="button"
                      disabled={rowBusy}
                      onClick={() => onDismiss(c.path)}
                      className="rounded-lg border border-[var(--border-hairline)] px-2.5 py-1 text-xs hover:bg-[var(--bg-subtle)] disabled:opacity-50"
                    >
                      Dismiss
                    </button>
                  </div>
                </div>
              );
            })}
          </div>
        )}
      </div>
    </div>
  );
}
